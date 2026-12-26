#!/usr/bin/env python3
"""Deterministic third-party license inventory generator for DDEAsim bundles.

Parses:
  - Cargo.lock + crates/*/Cargo.toml + `cargo metadata --locked --format-version 1`
  - pnpm-lock.yaml + node_modules/**/package.json
  - Bundled runtime & C toolchain components (WebView2, optional LLVM-MinGW)

Emits:
  - licenses.json
  - THIRD_PARTY_LICENSES.md
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import sys
import tomllib
from typing import Any


def load_cargo_lock(repo_root: pathlib.Path) -> list[dict[str, Any]]:
    lock_path = repo_root / "Cargo.lock"
    if not lock_path.is_file():
        raise FileNotFoundError(f"未找到依赖锁定文件：{lock_path}")
    data = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    return list(data.get("package", []))


def load_workspace_toml_licenses(repo_root: pathlib.Path) -> dict[tuple[str, str], dict[str, Any]]:
    out: dict[tuple[str, str], dict[str, Any]] = {}
    for cargo_toml in sorted((repo_root / "crates").rglob("Cargo.toml")):
        data = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
        pkg = data.get("package", {})
        name = pkg.get("name")
        version = pkg.get("version")
        if name and version:
            out[(name, version)] = {
                "license": pkg.get("license"),
                "repository": pkg.get("repository"),
                "authors": pkg.get("authors", []),
            }
    return out


def load_cargo_metadata(repo_root: pathlib.Path) -> dict[tuple[str, str], dict[str, Any]]:
    commands = [
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1"],
        ["cargo", "metadata", "--locked", "--format-version", "1"],
    ]
    last_err: Exception | None = None
    for cmd in commands:
        try:
            raw = subprocess.check_output(
                cmd,
                cwd=repo_root,
                text=True,
                stderr=subprocess.PIPE,
            )
            meta = json.loads(raw)
            mapping: dict[tuple[str, str], dict[str, Any]] = {}
            for pkg in meta.get("packages", []):
                mapping[(pkg["name"], pkg["version"])] = pkg
            return mapping
        except (subprocess.CalledProcessError, FileNotFoundError) as exc:
            last_err = exc
    raise RuntimeError(f"读取 Cargo 元数据失败：{last_err}")


def collect_rust_entries(repo_root: pathlib.Path) -> list[dict[str, Any]]:
    locked = load_cargo_lock(repo_root)
    ws_tomls = load_workspace_toml_licenses(repo_root)
    meta = load_cargo_metadata(repo_root)

    entries: list[dict[str, Any]] = []
    seen: set[tuple[str, str]] = set()
    for pkg in locked:
        name = str(pkg["name"])
        version = str(pkg["version"])
        source = pkg.get("source")
        # Exclude first-party workspace crates from third-party inventory
        if not source and (name, version) in ws_tomls:
            continue
        if (name, version) in seen:
            continue
        seen.add((name, version))

        m = meta.get((name, version), {})
        license_expr = m.get("license") or m.get("license_file") or "UNKNOWN"
        repository = m.get("repository") or m.get("homepage") or ""
        entries.append(
            {
                "name": name,
                "version": version,
                "license": license_expr,
                "repository": repository,
                "source": source or "path",
            }
        )

    entries.sort(key=lambda item: (item["name"].lower(), item["version"]))
    return entries


def parse_pnpm_lock(lock_path: pathlib.Path) -> tuple[dict[str, dict[str, Any]], set[str]]:
    if not lock_path.is_file():
        raise FileNotFoundError(f"未找到依赖锁定文件：{lock_path}")
    text = lock_path.read_text(encoding="utf-8")
    lines = text.splitlines()

    # Determine runtime (dependencies) vs dev (devDependencies) from importers
    runtime_pkgs: set[str] = set()
    section: str | None = None
    in_importers = False
    in_deps = False
    for line in lines:
        if line == "importers:":
            in_importers = True
            in_deps = False
            continue
        if in_importers:
            if line and not line.startswith(" "):
                in_importers = False
                in_deps = False
            elif re.match(r"^    dependencies:\s*$", line):
                in_deps = True
                continue
            elif re.match(r"^    [a-zA-Z]+:\s*$", line):
                in_deps = False
                continue
            elif in_deps:
                m = re.match(r"^      ([^\s:]+):\s*$", line)
                if m:
                    runtime_pkgs.add(m.group(1).strip("'\""))

    packages: dict[str, dict[str, Any]] = {}
    in_packages = False
    current_key: str | None = None
    for line in lines:
        if line == "packages:":
            in_packages = True
            section = "packages"
            continue
        if in_packages and line and not line.startswith(" "):
            break
        if not in_packages or section != "packages":
            continue
        pkg_match = re.match(r"^  ([^\s].*?):\s*$", line)
        if pkg_match:
            current_key = pkg_match.group(1).strip("'\"")
            packages[current_key] = {}
            continue
        if current_key is not None:
            kv = re.match(r"^    ([a-zA-Z0-9_-]+):\s*(.+?)\s*$", line)
            if kv:
                packages[current_key][kv.group(1)] = kv.group(2)

    return packages, runtime_pkgs


def index_installed_npm_packages(repo_root: pathlib.Path) -> dict[tuple[str, str], dict[str, Any]]:
    index: dict[tuple[str, str], dict[str, Any]] = {}
    pnpm_store = repo_root / "node_modules" / ".pnpm"
    search_roots: list[pathlib.Path] = []
    if pnpm_store.is_dir():
        for pkg_json in sorted(pnpm_store.glob("*/node_modules/*/package.json")):
            search_roots.append(pkg_json)
        for pkg_json in sorted(pnpm_store.glob("*/node_modules/@*/*/package.json")):
            search_roots.append(pkg_json)
    for ui_nm in sorted((repo_root / "ui" / "packages").glob("*/node_modules")):
        for pkg_json in sorted(ui_nm.glob("*/package.json")):
            search_roots.append(pkg_json)
        for pkg_json in sorted(ui_nm.glob("@*/*/package.json")):
            search_roots.append(pkg_json)

    for pkg_json in search_roots:
        try:
            data = json.loads(pkg_json.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        name = data.get("name")
        version = data.get("version")
        if name and version and (name, version) not in index:
            index[(str(name), str(version))] = data
    return index


def format_npm_license(pkg_data: dict[str, Any]) -> str:
    lic = pkg_data.get("license")
    if isinstance(lic, str) and lic.strip():
        return lic.strip()
    if isinstance(lic, dict) and lic.get("type"):
        return str(lic["type"]).strip()
    licenses = pkg_data.get("licenses")
    if isinstance(licenses, list) and licenses:
        parts = [
            str(item.get("type") or item)
            for item in licenses
            if isinstance(item, (dict, str))
        ]
        if parts:
            return " OR ".join(parts)
    return "UNKNOWN"


def format_npm_repo(pkg_data: dict[str, Any]) -> str:
    repo = pkg_data.get("repository")
    if isinstance(repo, str):
        return repo.strip()
    if isinstance(repo, dict) and repo.get("url"):
        return str(repo["url"]).strip()
    homepage = pkg_data.get("homepage")
    if isinstance(homepage, str):
        return homepage.strip()
    return ""


def collect_npm_entries(repo_root: pathlib.Path) -> list[dict[str, Any]]:
    locked_pkgs, runtime_roots = parse_pnpm_lock(repo_root / "pnpm-lock.yaml")
    installed_index = index_installed_npm_packages(repo_root)

    entries: list[dict[str, Any]] = []
    for key in sorted(locked_pkgs.keys()):
        meta = locked_pkgs[key]
        at_idx = key.rfind("@")
        if at_idx <= 0:
            continue
        name = key[:at_idx]
        version = key[at_idx + 1 :]
        pkg_data = installed_index.get((name, version))

        os_field = meta.get("os", "")
        cpu_field = meta.get("cpu", "")
        is_win_x64_or_any = ((not os_field) or ("win32" in os_field)) and (
            (not cpu_field) or ("x64" in cpu_field)
        )
        if pkg_data is None and not is_win_x64_or_any:
            # Non-win32-x64 platform-specific optional dependency not installed
            continue

        license_expr = format_npm_license(pkg_data) if pkg_data else "UNKNOWN"
        repo_url = format_npm_repo(pkg_data) if pkg_data else ""
        scope = "runtime" if name in runtime_roots else "dev-and-build"
        entries.append(
            {
                "name": name,
                "version": version,
                "license": license_expr,
                "repository": repo_url,
                "scope": scope,
                "installed": pkg_data is not None,
            }
        )

    three = repo_root / "ui/packages/pcb/node_modules/three"
    info = json.loads((three / "package.json").read_text(encoding="utf-8"))
    for item in entries:
        if item["name"] == "three" and item["version"] == info["version"]:
            item["licensePath"] = "models3d/three/LICENSE"
            item["licenseSha256"] = hashlib.sha256((three / "LICENSE").read_bytes()).hexdigest()
    entries.sort(key=lambda item: (item["name"].lower(), item["version"]))
    return entries


def collect_runtime_entries(
    webview2_loader_present: bool,
    llvm_mingw_bundled: bool,
    toolchain_info: dict[str, Any] | None,
) -> list[dict[str, Any]]:
    entries: list[dict[str, Any]] = [
        {
            "name": "Microsoft Edge WebView2 SDK (WebView2LoaderStatic)",
            "version": "webview2-com-sys 0.39.x",
            "license": "Microsoft Software License Terms (WebView2 SDK Redistributable)",
            "repository": "https://developer.microsoft.com/en-us/microsoft-edge/webview2/",
            "bundled": True,
            "notes": (
                "通过 webview2-com-sys 静态链接到 DDEAsim.exe。目标系统需安装 Microsoft Edge WebView2 Runtime。"
                + ("另附 WebView2Loader.dll。" if webview2_loader_present else "")
            ),
        },
        {
            "name": "ngspice.dll",
            "version": "46 Win64 (VS)",
            "license": "Modified BSD 为主，部分源码另适用 LGPL、MPL 或 GPL 等许可",
            "repository": "https://sourceforge.net/projects/ngspice/files/ng-spice-rework/old-releases/46/",
            "bundled": False,
            "notes": "仅 L2 原生求解需要。实际链接组件、相应源码及重链接义务尚未核清，不随包分发。",
        },
        {
            "name": "libomp140.x86_64.dll",
            "version": "ngspice 46 Win64 配套版",
            "license": "以该 OpenMP 二进制版本的授权条款为准，未核实再分发权",
            "repository": "https://sourceforge.net/projects/ngspice/files/ng-spice-rework/old-releases/46/",
            "bundled": False,
            "notes": "仅在本机与上述求解库同目录使用，不随包分发。",
        },
        {
            "name": "CSD18543Q3A.LIB",
            "version": "TI CSD18543Q3A（SLPM286）",
            "license": "以 Texas Instruments 原厂模型许可条款为准，未核实再分发权",
            "repository": "https://www.ti.com/lit/zip/slpm286",
            "bundled": False,
            "notes": "仅提供默认模型卡，原厂库不随包分发。用户须确认有权使用后自行配置；未实物校准。",
        }
    ]

    if llvm_mingw_bundled:
        entries.append(
            {
                "name": "LLVM-MinGW C 工具链（clang / lld / mingw-w64）",
                "version": "bundled",
                "license": "Apache-2.0 WITH LLVM-exception AND ZPL-2.1 AND MIT",
                "repository": "https://github.com/mstorsjo/llvm-mingw",
                "bundled": True,
                "notes": "位于 toolchain/llvm-mingw，供 C-Block 编译使用；调试还需 LLDB。",
            }
        )
    else:
        detected = (toolchain_info or {}).get("detectedToolchain") or "host-auto"
        entries.append(
            {
                "name": "外部 C/C++ 工具链（LLVM Clang / LLDB 或 MSVC）",
                "version": str(detected),
                "license": "Apache-2.0 WITH LLVM-exception (LLVM) / Proprietary (MSVC)",
                "repository": "https://llvm.org/",
                "bundled": False,
                "notes": "未随包提供，使用运行环境中的工具链。",
            }
        )

    entries.sort(key=lambda item: (item["name"].lower(), item["version"]))
    return entries


def collect_design_entries(repo_root: pathlib.Path) -> list[dict[str, Any]]:
    """原设计、许可和数据来源独立于程序运行时及软件包。"""
    original = "EKA-Buck-ab8d1e7/LICENSE"
    license_path = repo_root / "tests" / "pcb" / original
    designs = [{
        "name": "EKA-PiF-MCU_PSU",
        "version": "ab8d1e7eaecc3c129894ebfddc4d5dfca6c89705",
        "repository": "https://github.com/Blaze-Pascal/EKA-PiF-MCU_PSU",
        "license": "GPL-3.0",
        "licensePath": "fixtures/pcb/" + original,
        "licenseSha256": hashlib.sha256(license_path.read_bytes()).hexdigest(),
        "notes": "Blaze-Pascal 上游 KiCad 设计、工程说明与原始工作簿按原字节提供，"
                 "Buck负载实测.csv 为第 3 至 23 行的提取及复算表。原表 C2 按 V 解读。"
                 "PCB 工况与模型由项目另行建立，随附数据摘要见 fixtures/pcb/资源摘要.json。",
    }]
    root = repo_root / "tests" / "pcb" / "models3d"
    catalog = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
    license_digest = hashlib.sha256((root / "LICENSE.md").read_bytes()).hexdigest()
    for version in catalog["versions"].values():
        label = version.get("tag", "晶振 STEP")
        designs.append({
            "name": "KiCad 三维模型 " + label,
            "version": version["commit"],
            "repository": "https://gitlab.com/kicad/libraries/kicad-packages3D",
            "license": catalog["kicadLicense"],
            "licensePath": "models3d/LICENSE.md",
            "licenseSha256": license_digest,
            "creditsPath": "models3d/CREDITS.md",
            "notes": "KiCad 社区与各模型贡献者的署名见 [总表](models3d/CREDITS.md) 和"
                     "[分类署名](models3d/credits/)。[来源清单](models3d/manifest.json) 按提交登记原件。"
                     "晶振由 STEP 转换为 WRL，原件及衍生 GLB 网格均保留原许可。"
                     "[转换说明](models3d/README.md) 另列项目自行按尺寸构造的模型。",
        })
    return designs


def render_markdown(payload: dict[str, Any]) -> str:
    lines: list[str] = [
        "# 第三方许可与声明",
        "",
        "本清单列出 DDEAsim Windows x64 便携包运行和构建涉及的第三方依赖及工具链。",
        "",
        "## 汇总",
        "",
        f"- Rust 依赖（`Cargo.lock`）：{payload['summary']['rustCount']}",
        f"- JavaScript / TypeScript 依赖（`pnpm-lock.yaml`，win32-x64）：{payload['summary']['npmCount']}",
        f"- 运行时及工具链：{payload['summary']['runtimeCount']}",
        f"- 第三方硬件设计与资料共 {payload['summary']['designsCount']} 项",
        "",
        "## 1. 运行时及工具链",
        "",
        "| 组件 | 版本 | 许可 | 随包提供 | 说明 |",
        "| --- | --- | --- | --- | --- |",
    ]
    for item in payload["runtime"]:
        bundled = "是" if item["bundled"] else "否"
        lines.append(
            f"| {item['name']} | {item['version']} | {item['license']} | {bundled} | {item['notes']} |"
        )

    lines.extend(
        [
            "",
            "## 2. Rust 依赖（`Cargo.lock`）",
            "",
            "| 依赖 | 版本 | 许可 | 仓库 |",
            "| --- | --- | --- | --- |",
        ]
    )
    for item in payload["rust"]:
        repo = item["repository"] or "-"
        lines.append(
            f"| {item['name']} | {item['version']} | {item['license']} | {repo} |"
        )

    lines.extend(
        [
            "",
            "## 3. JavaScript / TypeScript 依赖（`pnpm-lock.yaml`）",
            "",
            "| 依赖 | 版本 | 用途 | 许可 | 仓库 |",
            "| --- | --- | --- | --- | --- |",
        ]
    )
    for item in payload["npm"]:
        repo = item["repository"] or "-"
        scope = "运行时" if item["scope"] == "runtime" else "开发与构建"
        label = item["license"]
        if "licensePath" in item:
            label = f"[{label} 原许可]({item['licensePath']})"
        lines.append(
            f"| {item['name']} | {item['version']} | {scope} | {label} | {repo} |"
        )

    lines.extend(["", "## 4. 第三方硬件设计与资料", ""])
    for item in payload["designs"]:
        segment = "/-/tree/" if "creditsPath" in item else "/tree/"
        link = item["repository"] + segment + item["version"]
        lines.extend([
            f"- [{item['name']}]({link})，提交 `{item['version']}`，"
            f"随附 [{item['license']} 原许可]({item['licensePath']})。",
            f"  {item['notes']}",
            "",
        ])
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="生成第三方依赖清单 THIRD_PARTY_LICENSES.md 和 licenses.json。"
    )
    parser.add_argument(
        "--repo-root",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parent.parent,
        help="仓库根目录，默认为 packaging 的上级目录。",
    )
    parser.add_argument(
        "--out-dir",
        type=pathlib.Path,
        required=True,
        help="第三方依赖清单输出目录。",
    )
    parser.add_argument(
        "--webview2-loader-bundled",
        action="store_true",
        help="标记已随包提供 WebView2Loader.dll。",
    )
    parser.add_argument(
        "--llvm-mingw-bundled",
        action="store_true",
        help="标记已随包提供 toolchain/llvm-mingw。",
    )
    parser.add_argument(
        "--toolchain-json",
        type=pathlib.Path,
        default=None,
        help="可选的工具链配置文件，用于补充运行时声明。",
    )
    args = parser.parse_args(argv)

    repo_root = args.repo_root.resolve()
    out_dir = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    toolchain_info: dict[str, Any] | None = None
    if args.toolchain_json and args.toolchain_json.is_file():
        toolchain_info = json.loads(args.toolchain_json.read_text(encoding="utf-8"))

    rust_entries = collect_rust_entries(repo_root)
    npm_entries = collect_npm_entries(repo_root)
    runtime_entries = collect_runtime_entries(
        webview2_loader_present=args.webview2_loader_bundled,
        llvm_mingw_bundled=args.llvm_mingw_bundled,
        toolchain_info=toolchain_info,
    )

    design_entries = collect_design_entries(repo_root)
    payload: dict[str, Any] = {
        "schemaVersion": "1.0",
        "summary": {
            "rustCount": len(rust_entries),
            "npmCount": len(npm_entries),
            "runtimeCount": len(runtime_entries),
            "designsCount": len(design_entries),
        },
        "runtime": runtime_entries,
        "designs": design_entries,
        "rust": rust_entries,
        "npm": npm_entries,
    }

    json_path = out_dir / "licenses.json"
    md_path = out_dir / "THIRD_PARTY_LICENSES.md"

    json_path.write_text(
        json.dumps(payload, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    md_path.write_text(render_markdown(payload), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())

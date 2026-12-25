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
        raise FileNotFoundError(f"Cargo.lock not found at {lock_path}")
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
    raise RuntimeError(f"Failed to query cargo metadata: {last_err}")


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
        raise FileNotFoundError(f"pnpm-lock.yaml not found at {lock_path}")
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
                "Statically linked into desktop_host.exe via webview2-com-sys; "
                + (
                    "WebView2Loader.dll also bundled."
                    if webview2_loader_present
                    else "requires Microsoft Edge WebView2 Runtime on target Windows host."
                )
            ),
        }
    ]

    if llvm_mingw_bundled:
        entries.append(
            {
                "name": "LLVM-MinGW C Toolchain (clang / lld / mingw-w64)",
                "version": "bundled",
                "license": "Apache-2.0 WITH LLVM-exception AND ZPL-2.1 AND MIT",
                "repository": "https://github.com/mstorsjo/llvm-mingw",
                "bundled": True,
                "notes": "Bundled under toolchain/llvm-mingw for C-Block compilation and LLDB debugging.",
            }
        )
    else:
        detected = (toolchain_info or {}).get("detectedToolchain") or "host-auto"
        entries.append(
            {
                "name": "External Host C/C++ Toolchain (LLVM Clang / LLDB or MSVC)",
                "version": str(detected),
                "license": "Apache-2.0 WITH LLVM-exception (LLVM) / Proprietary (MSVC)",
                "repository": "https://llvm.org/",
                "bundled": False,
                "notes": "Not bundled inside archive; resolved at runtime via toolchain/toolchain.json or host PATH.",
            }
        )

    entries.sort(key=lambda item: (item["name"].lower(), item["version"]))
    return entries


def render_markdown(payload: dict[str, Any]) -> str:
    lines: list[str] = [
        "# Third-Party Licenses & Notices",
        "",
        "This document lists the third-party open-source packages, runtime components, "
        "and toolchain notices included in or used to build DDEAsim standalone Windows x64 bundles.",
        "",
        "## Summary",
        "",
        f"- Rust crates (`Cargo.lock`): {payload['summary']['rustCount']}",
        f"- JavaScript / TypeScript packages (`pnpm-lock.yaml`, win32-x64): {payload['summary']['npmCount']}",
        f"- Runtime & Toolchain notices: {payload['summary']['runtimeCount']}",
        "",
        "## 1. Runtime & Toolchain Components",
        "",
        "| Component | Version | License | Bundled | Notes |",
        "| --- | --- | --- | --- | --- |",
    ]
    for item in payload["runtime"]:
        bundled = "yes" if item["bundled"] else "no"
        lines.append(
            f"| {item['name']} | {item['version']} | {item['license']} | {bundled} | {item['notes']} |"
        )

    lines.extend(
        [
            "",
            "## 2. Rust Crates (`Cargo.lock`)",
            "",
            "| Crate | Version | License | Repository |",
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
            "## 3. JavaScript / TypeScript Packages (`pnpm-lock.yaml`)",
            "",
            "| Package | Version | Scope | License | Repository |",
            "| --- | --- | --- | --- | --- |",
        ]
    )
    for item in payload["npm"]:
        repo = item["repository"] or "-"
        lines.append(
            f"| {item['name']} | {item['version']} | {item['scope']} | {item['license']} | {repo} |"
        )

    lines.append("")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Generate deterministic THIRD_PARTY_LICENSES.md and licenses.json."
    )
    parser.add_argument(
        "--repo-root",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parent.parent,
        help="Repository root directory (defaults to parent of packaging/).",
    )
    parser.add_argument(
        "--out-dir",
        type=pathlib.Path,
        required=True,
        help="Directory where THIRD_PARTY_LICENSES.md and licenses.json will be written.",
    )
    parser.add_argument(
        "--webview2-loader-bundled",
        action="store_true",
        help="Mark WebView2Loader.dll as bundled in the target directory.",
    )
    parser.add_argument(
        "--llvm-mingw-bundled",
        action="store_true",
        help="Mark toolchain/llvm-mingw as bundled in the target directory.",
    )
    parser.add_argument(
        "--toolchain-json",
        type=pathlib.Path,
        default=None,
        help="Optional path to toolchain/toolchain.json to enrich runtime notices.",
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

    payload: dict[str, Any] = {
        "schemaVersion": "1.0",
        "summary": {
            "rustCount": len(rust_entries),
            "npmCount": len(npm_entries),
            "runtimeCount": len(runtime_entries),
        },
        "runtime": runtime_entries,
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

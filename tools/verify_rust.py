"""Run the original G1 black-box contracts against a Rust release build (Windows x64)."""

import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
TESTS = ROOT / "tests"
UI = ROOT / "ui/packages/workbench/dist"
MODES = ("open", "pi", "native", "hardware", "native-hardware")


def run(cwd, *args, env=None):
    print(">", subprocess.list2cmdline(args), flush=True)
    subprocess.run(args, cwd=cwd, check=True, timeout=900, env=env)


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def invoke(*args):
    result = subprocess.run(args, capture_output=True, timeout=150)
    check(result.returncode == 0, f"{args}: {result.stdout[-1024:]!r} {result.stderr[-1024:]!r}")
    return json.loads(result.stdout)


def frames(directory):
    number = 1
    while (path := directory / f"waves/{number}.json").exists():
        yield from json.loads(path.read_bytes())["frames"]
        number += 1


def compare(reference, candidate):
    """Check all discrete decisions exactly. Measure (don't round) continuous differences."""
    max_v = max_i = max_duty = 0.0
    samples = commits = 0
    for left, right in zip(frames(reference), frames(candidate), strict=True):
        commits += 1
        for key in ("s", "time", "microstep", "units"):
            check(left[key] == right[key], f"{key} differs at commit {commits}")
        for key in ("gate", "active", "shadow", "calls"):
            check(left["values"][key] == right["values"][key], f"{key} differs at commit {commits}")
        max_duty = max(max_duty, abs(left["values"]["duty"] - right["values"]["duty"]))
        for a, b in zip(left["events"], right["events"], strict=True):
            check((a["source"], a["tick"]) == (b["source"], b["tick"]), f"event mismatch at {commits}")
            for side in ("left", "right"):
                check(math.isclose(a[side], b[side], rel_tol=1e-6, abs_tol=1e-6),
                      f"event value mismatch: {a}, {b}")
        for (t, v, i, g), (u, w, j, h) in zip(left["trace"], right["trace"], strict=True):
            check((t, g) == (u, h), f"gate or time mismatch at sample {samples}")
            check(all(map(math.isfinite, (v, i, w, j))), "invalid sample")
            max_v = max(max_v, abs(v - w))
            max_i = max(max_i, abs(i - j))
            samples += 1
    check((commits, samples) == (2001, 200001), "missing trace samples")
    # Additional migration guard; joint.py separately checks the original V05 thresholds.
    check(max(max_v, max_i, max_duty) <= 1e-6, f"large solver drift: {max_v}, {max_i}, {max_duty}")
    return dict(samples=samples, commits=commits, maxVolts=max_v, maxAmps=max_i, maxDuty=max_duty)


def cross_check(cli, cpp, evidence):
    results = {}
    for mode in MODES:
        old, new = evidence / f"cpp-{mode}", evidence / mode
        report = invoke(cpp, "run", evidence / f"{mode}.ddec", "--out", old)
        check(report["digest"] == json.loads((new / "manifest.json").read_bytes())["digest"],
              f"incompatible snapshot digest for {mode}")
        for reader, record in ((cli, old), (cpp, new)):
            check(invoke(reader, "recover", record)["D"] == 2001,
                  f"{reader} cannot verify foreign recording {record}")
        results[mode] = compare(old, new)
        files = [Path("events.jsonl"), Path("metrics.json")]
        files.extend(p.relative_to(old) for p in (old / "waves").glob("*.json"))
        check(len(files) == 66, f"unexpected block count: {mode}")
        for file in files:
            check((old / file).read_bytes() == (new / file).read_bytes(),
                  f"{mode}: wire bytes differ in {file}")
        results[mode]["identicalFiles"] = len(files)
        print(mode, results[mode], flush=True)
    for reader, source, destination in ((cli, "cpp-native-hardware", "rust-replay-cpp"),
                                        (cpp, "pi", "cpp-replay-rust")):
        replay = invoke(reader, "replay", evidence / source, "--out", evidence / destination)
        check(replay["match"] and replay["S"] == replay["D"] == 2001, f"{source}: replay differs")
    (evidence / "cross-check.json").write_text(json.dumps(results, indent=2), encoding="utf-8")


def cli_tests(work, binaries, desktop):
    cli, diff = binaries / "ddea.exe", binaries / "ddea_diff.exe"
    seed, host = binaries / "app_snapshot_seed.exe", binaries / "desktop_host.exe"
    fixtures = TESTS / "app/fixtures"

    def cmake(test, **definitions):
        options = [f"-D{k}={v}" for k, v in definitions.items()]
        run(work, "cmake", *options, "-P", TESTS / f"{test}_test.cmake")

    cmake("platform/cli", CLI=cli)
    cmake("app/ddea_diff_cli", CLI=diff, FIXTURE_DIR=fixtures)
    cmake("app/recalc_v01", CLI=diff, FIXTURE_DIR=fixtures, SCRIPT=ROOT / "tools/recalc_v01.py",
          PYTHON=sys.executable)
    cmake("app/regression_cli", CLI=diff, FIXTURE_DIR=fixtures, SEED=seed,
          RECALC_SCRIPT=ROOT / "tools/recalc_a2.py", PYTHON=sys.executable)
    run(work, sys.executable, "-B", TESTS / "app/p2_cli_test.py", cli, diff, TESTS / "platform/fixtures")
    if desktop:
        cmake("app/desktop_host_smoke", HOST=host, UI_DIR=UI, FIXTURE=fixtures / "b0_buck_reference.json")
        cmake("app/desktop_host_a2", HOST=host, UI_DIR=UI, SEED=seed, PYTHON=sys.executable)
        run(work, sys.executable, "-B", ROOT / "crates/desktop/tests/webview2.py", "-v",
            env=dict(os.environ, DDEA_DESKTOP_HOST=str(host)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=ROOT / "target/release")
    parser.add_argument("--cpp-cli", type=Path, help="also run the original C++ G1 binary for each mode")
    parser.add_argument("--headless", action="store_true", help="skip WebView2; not a full acceptance run")
    parser.add_argument("--suite", choices=("cli", "joint", "all"), default="all")
    args = parser.parse_args()
    if args.cpp_cli and args.suite == "cli":
        parser.error("--cpp-cli requires the joint or all suite")
    binaries = args.bin.resolve()
    if not args.headless:
        check((UI / "index.html").is_file(), "Build the Web UI first")
    base = ROOT / "target/acceptance"
    base.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="rust-", dir=base))
    print("Evidence:", work, flush=True)
    if args.suite != "joint":
        cli_tests(work, binaries, not args.headless)
    if args.suite != "cli":
        cli = binaries / "ddea.exe"
        run(work, sys.executable, "-B", TESTS / "g1/reference/verify.py", "--self-test")
        desktop = [] if args.headless else ["--host", binaries / "desktop_host.exe", "--ui", UI]
        run(work, sys.executable, "-B", TESTS / "g1/acceptance/joint.py", "--cli", cli,
            "--diff", binaries / "ddea_diff.exe", "--variants", binaries / "g1_variants.exe", *desktop)
        report, = work.glob("g1-*/report.json")
        check(json.loads(report.read_bytes())["ok"], "incomplete acceptance report")
        if args.cpp_cli:
            cross_check(cli, args.cpp_cli.resolve(), report.parent)
    print("PASS:", args.suite, "headless" if args.headless else "with desktop", work)


if __name__ == "__main__":
    main()

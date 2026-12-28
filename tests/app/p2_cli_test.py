"""Exercise the real worker/recorder -> A2 path, including a torn prefix."""

import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def run(*args, expected=0):
    result = subprocess.run(args, capture_output=True, encoding="utf-8", timeout=40)
    if result.returncode != expected:
        raise AssertionError((args, result.returncode, result.stdout, result.stderr))
    return json.loads(result.stdout)


def snapshot(root):
    return {p: (p.stat().st_mtime_ns, p.read_bytes()) for p in root.rglob("*") if p.is_file()}


def test_records(ddea, diff, fixtures, temp):
    pi, replay, stimulus = (temp / name for name in ("闭环输入", "replay", "stimulus"))
    run(ddea, "run", fixtures / "pi.ddea", "--out", pi)
    run(ddea, "replay", pi, "--out", replay)
    refused = run(ddea, "run", fixtures / "buck.ddec", "--out", stimulus, expected=2)
    assert refused["diagnostics"][0]["code"] == "circuit.wiring_version" and not stimulus.exists()
    archive = temp / "固定历史样本"
    env = dict(os.environ, DDEA_STIMULUS_DIR=str(archive),
               DDEA_STIMULUS_WORKER=str(ddea.with_name("ddea_worker.exe").resolve()))
    subprocess.run(["cargo", "test", "--release", "--locked", "-p", "ddea-runtime", "--test", "archived_stimulus"],
                   env=env, cwd=Path(__file__).resolve().parents[2], check=True, timeout=300)
    assert run(ddea, "replay", archive / "archive", "--out", stimulus)["match"]
    before = snapshot(temp)
    report = run(diff, "--metrics", pi, "--json")
    assert report["passed"] and report["isComplete"] and report["simulated"] is False
    assert report["format"] == "ddea.p2/1" and report["workload"] == "pi-samples"
    assert report["lastCommitS"] == report["verifiedPrefixD"] == 7 and report["eventCount"] == 6
    assert report["signals"]["vout"]["sampleCount"] == 7
    assert math.isclose(report["signals"]["vout"]["mean"], 11.5)
    assert math.isclose(report["signals"]["duty"]["max"], 0.5203)

    report = run(diff, "--metrics", stimulus, "--json")
    assert report["workload"] == "stimulus" and report["simulated"] is False
    assert report["verifiedPrefixD"] == 5 and report["eventCount"] == 2
    assert set(report["signals"]) == {"duty"}  # A circuit input is not a simulated Vout.
    assert math.isclose(report["signals"]["duty"]["rms"], math.sqrt((0.5**2 + 0.6**2) / 2))
    report = run(diff, pi, replay, "--json")
    assert report["passed"] and report["equivalent"] and report["metricsComparison"]["computed"]
    assert report["baseline"]["runId"] != report["candidate"]["runId"]
    assert report["baseline"]["simulated"] is False and report["candidate"]["hasWaveforms"]
    assert report["eventCount"] == {"baseline": 6, "candidate": 6}
    assert snapshot(temp) == before

    project = json.loads((fixtures / "pi.ddea").read_text(encoding="utf-8"))
    project["experiment"]["workload"]["samples"] = [12, 10] * 70
    long_input, changed = temp / "changed.ddea", temp / "changed"
    long_input.write_text(json.dumps(project), encoding="utf-8")
    run(ddea, "run", long_input, "--out", changed)
    difference = run(diff, pi, changed, "--json", expected=3)
    assert not difference["passed"] and not difference["equivalent"]
    div = difference["firstDivergence"]
    assert div["category"] == "event.state_mismatch"
    assert div["baselineEvent"]["tick"] == 1 and div["baselineEvent"]["source"] == "duty"
    assert div["baselineEvent"]["stateChanges"] == {"left": 0.5, "right": 0.5101}

    # The third block is intact but cannot extend D past the corrupted second block.
    assert (changed / "waves/3.index.json").is_file()
    (changed / "waves/2.json").write_bytes(b"bad")
    before = snapshot(changed)
    recovered = run(ddea, "recover", changed)["D"]
    prefix = run(diff, "--metrics", changed, "--json", expected=3)
    assert not prefix["passed"] and not prefix["isComplete"] and prefix["lastCommitS"] == 140
    assert prefix["verifiedPrefixD"] == prefix["signals"]["duty"]["sampleCount"] == recovered == 64
    assert prefix["eventCount"] == 63 and prefix["exceedances"][0]["category"] == "run.incomplete"
    assert snapshot(changed) == before

    # No fallback to unverified raw JSON when evidence is inconsistent.
    for name, relative, field, value in [
        ("spoof", "manifest.json", "simulated", True),
        ("counts", "metrics.json", "events", 0),
        ("digest", "snapshot/input.json", "digest", "0" * 64),
    ]:
        bad = shutil.copytree(pi, temp / name)
        path = bad / relative
        doc = json.loads(path.read_text(encoding="utf-8"))
        doc[field] = value
        path.write_text(json.dumps(doc), encoding="utf-8")
        assert not run(diff, "--metrics", bad, "--json", expected=2)["ok"]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="P2 A2 ", dir=Path.cwd()) as directory:
        test_records(*map(Path, sys.argv[1:]), Path(directory))

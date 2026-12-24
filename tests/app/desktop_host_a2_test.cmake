cmake_minimum_required(VERSION 3.24)

if(NOT HOST OR NOT DDEA OR NOT UI_DIR OR NOT PLATFORM_FIXTURE_DIR OR NOT PYTHON)
    message(FATAL_ERROR "Usage: -DHOST=<desktop_host> -DDDEA=<ddea> -DUI_DIR=<ui_dist> -DPLATFORM_FIXTURE_DIR=<dir> -DPYTHON=<python> [-DSMOKE_REPORT=<path>]")
endif()

if(NOT EXISTS "${UI_DIR}/index.html")
    message(FATAL_ERROR "UI dist not found at '${UI_DIR}/index.html'; run: pnpm --dir ui build")
endif()

string(RANDOM LENGTH 10 suffix)
set(work "${CMAKE_CURRENT_BINARY_DIR}/desktop_host_a2_${suffix}")
file(REMOVE_RECURSE "${work}")
file(MAKE_DIRECTORY "${work}")

if(NOT SMOKE_REPORT)
    set(SMOKE_REPORT "${work}/desktop_host_a2_smoke_report.json")
endif()
file(REMOVE "${SMOKE_REPORT}")

# 1. Seed authentic snapshot via `ddea run`
set(p1_dir "${work}/p1_seed")
execute_process(
    COMMAND "${DDEA}" run "${PLATFORM_FIXTURE_DIR}/buck.ddec" --out "${p1_dir}"
    RESULT_VARIABLE ddea_exit
    OUTPUT_VARIABLE ddea_out
    ERROR_VARIABLE ddea_err
    ENCODING UTF-8)
if(NOT "${ddea_exit}" STREQUAL "0")
    message(FATAL_ERROR "ddea run failed (${ddea_exit}): ${ddea_out}\n${ddea_err}")
endif()

# 2. Build an incomplete ddea.run/1 directory (S=105, D=100) + record initial file hashes/mtimes
set(run_dir "${work}/incomplete_run")
set(prep_py "${work}/prep_incomplete_run.py")
file(WRITE "${prep_py}" [=[
import hashlib
import json
import math
from pathlib import Path
import shutil
import struct
import sys
import zlib

run_dir = Path(sys.argv[1])
p1_dir = Path(sys.argv[2])
snap_file = p1_dir / "snapshot" / "input.json"
snap = json.loads(snap_file.read_text(encoding="utf-8"))

(run_dir / "snapshot").mkdir(parents=True, exist_ok=True)
(run_dir / "waves").mkdir(parents=True, exist_ok=True)
shutil.copyfile(snap_file, run_dir / "snapshot" / "input.json")

SAMPLE_STRUCT = struct.Struct("<IB3xdd")

def write_block(path: Path, block_seq: int, c_start: int, c_end: int, flags: int, samples: list[tuple[int, int, float, float]]) -> None:
    payload = b"".join(SAMPLE_STRUCT.pack(sig, side, t, val) for sig, side, t, val in samples)
    payload_crc = zlib.crc32(payload) & 0xFFFFFFFF
    hdr_wo_crc = struct.pack(
        "<8sIIQQQIIIII",
        b"DDEAWAV1", 1, flags, block_seq, c_start, c_end, 2, len(samples), payload_crc, 0, 0
    )
    hdr_crc = zlib.crc32(hdr_wo_crc) & 0xFFFFFFFF
    path.write_bytes(hdr_wo_crc + struct.pack("<I", hdr_crc) + payload)

dict_doc = {
    "schemaVersion": "1.0",
    "timescale": {"timeUnit": "s", "tickSeconds": 1e-8, "epochSeconds": 0.0},
    "signals": [
        {"id": "v_out", "name": "Output Voltage", "quantity": "voltage", "unit": "V", "kind": "analog"},
        {"id": "i_l", "name": "Inductor Current", "quantity": "current", "unit": "A", "kind": "analog"},
    ],
}
(run_dir / "waves" / "dictionary.json").write_text(json.dumps(dict_doc, indent=2), encoding="utf-8")

b1 = []
b2 = []
b3 = []
for k in range(300):
    t = k * 1e-5
    v = 12.0 + 0.2 * math.sin(k * 0.1)
    i = 2.0 + 0.3 * math.cos(k * 0.1)
    target = b1 if k < 100 else (b2 if k < 200 else b3)
    target.append((0, 0, t, v))
    target.append((1, 0, t, i))

write_block(run_dir / "waves" / "block_000001.bin", 1, 1, 50, 0, b1)
write_block(run_dir / "waves" / "block_000002.bin", 2, 51, 100, 0, b2)
write_block(run_dir / "waves" / "block_000003.bin", 3, 101, 104, 0, b3)

# index.json publishedSeq=100, events covered to 102, manifest S=105 -> verifiedPrefixD == 100
(run_dir / "waves" / "index.json").write_text(
    json.dumps({"schemaVersion": "1.0", "publishedSeq": 100}, indent=2), encoding="utf-8"
)
(run_dir / "events.jsonl").write_text(
    json.dumps({"time": 0.0005, "tick": 50000, "microstep": 0, "priority": 0, "stableId": "buck/pwm/load", "sequence": 0, "commitSeq": 50, "registers": {"period": 1000}}) + "\n" +
    json.dumps({"recordType": "coverage", "coveredCommitSeq": 102, "time": 0.002}) + "\n",
    encoding="utf-8",
)
(run_dir / "diagnostics.jsonl").write_text(
    json.dumps({"severity": "warning", "code": "solver.step_cut", "instancePath": "circuit/L1", "time": 0.0015, "message": "Step reduced during transient", "suggestion": "Inspect inductor current"}) + "\n",
    encoding="utf-8",
)
(run_dir / "manifest.json").write_text(
    json.dumps({
        "format": "ddea.run/1",
        "runId": "a2_smoke_incomplete_100",
        "digest": snap["digest"],
        "simulated": True,
        "status": "cancelled",
        "terminationReason": "force_kill",
        "lastCommitSeq": 105,
        "publishedPrefixSeq": 100,
    }, indent=2),
    encoding="utf-8",
)

snapshot_state = {}
for p in sorted(run_dir.rglob("*")):
    if p.is_file():
        st = p.stat()
        snapshot_state[p.relative_to(run_dir).as_posix()] = {
            "size": st.st_size,
            "mtime_ns": st.st_mtime_ns,
            "sha256": hashlib.sha256(p.read_bytes()).hexdigest(),
        }
Path(sys.argv[3]).write_text(json.dumps(snapshot_state, indent=2), encoding="utf-8")
]=])

set(dir_snap_file "${work}/run_dir_before.json")
execute_process(
    COMMAND "${PYTHON}" "${prep_py}" "${run_dir}" "${p1_dir}" "${dir_snap_file}"
    RESULT_VARIABLE prep_exit
    OUTPUT_VARIABLE prep_out
    ERROR_VARIABLE prep_err
    ENCODING UTF-8)
if(NOT "${prep_exit}" STREQUAL "0")
    message(FATAL_ERROR "prep_incomplete_run.py failed (${prep_exit}): ${prep_out}\n${prep_err}")
endif()

# 3. Launch desktop_host --smoke --run-dir <run_dir> --smoke-report <SMOKE_REPORT>
execute_process(
    COMMAND "${HOST}" --smoke --ui-dir "${UI_DIR}" --run-dir "${run_dir}" --smoke-report "${SMOKE_REPORT}"
    OUTPUT_VARIABLE stdout_var
    ERROR_VARIABLE stderr_var
    RESULT_VARIABLE exit_code
    ENCODING UTF-8)

if(NOT "${exit_code}" STREQUAL "0")
    set(report_diag "")
    if(EXISTS "${SMOKE_REPORT}")
        file(READ "${SMOKE_REPORT}" report_diag)
    endif()
    message(FATAL_ERROR
        "desktop_host --smoke --run-dir exited with ${exit_code}\nstdout: ${stdout_var}\nstderr: ${stderr_var}\nsmoke-report: ${report_diag}")
endif()

if(NOT EXISTS "${SMOKE_REPORT}")
    message(FATAL_ERROR "Smoke report missing: ${SMOKE_REPORT}")
endif()

file(READ "${SMOKE_REPORT}" report_json)

# 4. Assert A2 smoke report fields + read-only run_dir integrity via Python (exact UTF-8 Chinese substring check)
set(verify_py "${work}/verify_a2_smoke.py")
file(WRITE "${verify_py}" [=[
import hashlib
import json
from pathlib import Path
import sys

report = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
before = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
run_dir = Path(sys.argv[3])

assert report.get("ok") is True, f"Expected ok=True: {report}"
assert report.get("scopeRendered") is True, f"Expected scopeRendered=True: {report}"
assert report.get("sharedBufferPosted") is True, f"Expected sharedBufferPosted=True: {report}"
assert int(report.get("sharedBufferBytes", 0)) > 0, f"Expected sharedBufferBytes>0: {report}"
assert report.get("sharedBufferReceived") is True, f"Expected sharedBufferReceived=True: {report}"
assert int(report.get("envelopeSignalCount", 0)) > 0, f"Expected envelopeSignalCount>0: {report}"
assert int(report.get("envelopeBucketCount", 0)) > 0, f"Expected envelopeBucketCount>0: {report}"
assert report.get("incompleteBannerRendered") is True, f"Expected incompleteBannerRendered=True: {report}"

banner_text = report.get("incompleteBannerText", "")
expected_marker = "不完整前缀（截至 D=100）"
assert expected_marker in banner_text, f"Expected {expected_marker!r} in {banner_text!r}"
assert report.get("verifiedPrefixD") == 100, f"Expected verifiedPrefixD=100: {report}"
assert report.get("isComplete") is False, f"Expected isComplete=False: {report}"
assert int(report.get("diagnosticCount", 0)) > 0, f"Expected diagnosticCount>0: {report}"

after = {}
for p in sorted(run_dir.rglob("*")):
    if p.is_file():
        st = p.stat()
        after[p.relative_to(run_dir).as_posix()] = {
            "size": st.st_size,
            "mtime_ns": st.st_mtime_ns,
            "sha256": hashlib.sha256(p.read_bytes()).hexdigest(),
        }
assert after == before, f"Run directory modified during read-only inspection!\nbefore={before}\nafter={after}"
]=])

execute_process(
    COMMAND "${PYTHON}" "${verify_py}" "${SMOKE_REPORT}" "${dir_snap_file}" "${run_dir}"
    RESULT_VARIABLE ver_exit
    OUTPUT_VARIABLE ver_out
    ERROR_VARIABLE ver_err
    ENCODING UTF-8)
if(NOT "${ver_exit}" STREQUAL "0")
    message(FATAL_ERROR "A2 smoke verification failed (${ver_exit}):\n${ver_out}\n${ver_err}\nreport=${report_json}")
endif()

file(REMOVE_RECURSE "${work}")

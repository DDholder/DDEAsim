cmake_minimum_required(VERSION 3.24)

if(NOT CLI OR NOT DDEA OR NOT FIXTURE_DIR OR NOT PLATFORM_FIXTURE_DIR OR NOT RECALC_SCRIPT OR NOT PYTHON)
    message(FATAL_ERROR "Missing required -D arguments for regression_cli_test.cmake")
endif()

string(RANDOM LENGTH 10 suffix)
set(work "${CMAKE_CURRENT_BINARY_DIR}/regression_cli_${suffix}")
file(REMOVE_RECURSE "${work}")
file(MAKE_DIRECTORY "${work}")

# 1. Generate an authentic snapshot via `ddea run`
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

# 2. Generate test run directories (complete_a, complete_b, rms_bad, incomplete) via Python
set(gen_py "${work}/gen_runs.py")
file(WRITE "${gen_py}" [=[
import json
import math
from pathlib import Path
import shutil
import struct
import sys
import zlib

work = Path(sys.argv[1])
p1_dir = Path(sys.argv[2])
snap = json.loads((p1_dir / "snapshot" / "input.json").read_text(encoding="utf-8"))
digest = snap["digest"]

HEADER_STRUCT = struct.Struct("<8sIIQQQIIIIII")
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

def make_run(name: str, rms_scale: float = 1.0, incomplete: bool = False) -> None:
    rdir = work / name
    (rdir / "snapshot").mkdir(parents=True, exist_ok=True)
    (rdir / "waves").mkdir(parents=True, exist_ok=True)
    shutil.copyfile(p1_dir / "snapshot" / "input.json", rdir / "snapshot" / "input.json")

    dict_doc = {
        "schemaVersion": "1.0",
        "timescale": {"timeUnit": "s", "tickSeconds": 1e-8, "epochSeconds": 0.0},
        "signals": [
            {"id": "v_out", "name": "Vout", "quantity": "voltage", "unit": "V", "kind": "analog"},
            {"id": "i_ac", "name": "IAC", "quantity": "current", "unit": "A", "kind": "analog"},
        ],
    }
    (rdir / "waves" / "dictionary.json").write_text(json.dumps(dict_doc, indent=2), encoding="utf-8")

    # 10 cycles at 50 Hz = 0.2 s, 8001 samples -> 2 blocks
    n = 8001
    b1 = []
    b2 = []
    v_vals = []
    for k in range(n):
        t = 0.2 * (k / (n - 1))
        v = 12.0 + 0.1 * math.sin(2.0 * math.pi * 50.0 * t)
        i_ac = 10.0 * math.sin(2.0 * math.pi * 50.0 * t) + 0.30 * math.sin(2.0 * math.pi * 150.0 * t)
        v_vals.append((t, v))
        target = b1 if k < 4000 else b2
        target.append((0, 0, t, v))
        target.append((1, 0, t, i_ac))

    write_block(rdir / "waves" / "block_000001.bin", 1, 1, 50, 0, b1)
    if not incomplete:
        write_block(rdir / "waves" / "block_000002.bin", 2, 51, 100, 1, b2)

    (rdir / "waves" / "index.json").write_text(json.dumps({"schemaVersion": "1.0", "publishedSeq": 50 if incomplete else 100}, indent=2), encoding="utf-8")
    (rdir / "events.jsonl").write_text(
        json.dumps({"recordType": "coverage", "coveredCommitSeq": 50 if incomplete else 100, "time": 0.2}) + "\n",
        encoding="utf-8",
    )
    (rdir / "diagnostics.jsonl").write_text(
        json.dumps({"severity": "info", "code": "run.info", "message": "Fixture run"}) + "\n",
        encoding="utf-8",
    )

    # Exact trapezoidal mean/rms of v_out over [0, 0.2]
    sum_y = 0.0
    sum_y2 = 0.0
    for k in range(n - 1):
        t0, y0 = v_vals[k]
        t1, y1 = v_vals[k + 1]
        dt = t1 - t0
        sum_y += 0.5 * (y0 + y1) * dt
        sum_y2 += 0.5 * (y0 * y0 + y1 * y1) * dt
    v_mean = sum_y / 0.2
    v_rms = math.sqrt(sum_y2 / 0.2) * rms_scale

    metrics_doc = {
        "schemaVersion": "1.0",
        "statisticalWindow": {"startTime": 0.0, "endTime": 0.2, "integrationMethod": "variable_timestep_trapezoidal"},
        "signals": {
            "v_out": {"sampleCount": n, "mean": v_mean, "rms": v_rms, "min": 11.9, "max": 12.1},
        },
    }
    (rdir / "metrics.json").write_text(json.dumps(metrics_doc, indent=2), encoding="utf-8")

    manifest_doc = {
        "format": "ddea.run/1",
        "runId": f"run_{name}",
        "digest": digest,
        "simulated": True,
        "status": "cancelled" if incomplete else "completed",
        "terminationReason": "force_kill" if incomplete else "normal",
        "lastCommitSeq": 100,
        "publishedPrefixSeq": 50 if incomplete else 100,
    }
    (rdir / "manifest.json").write_text(json.dumps(manifest_doc, indent=2), encoding="utf-8")

make_run("complete_a")
make_run("complete_b")
make_run("rms_bad", rms_scale=1.0005)
make_run("incomplete", incomplete=True)
]=])

execute_process(
    COMMAND "${PYTHON}" "${gen_py}" "${work}" "${p1_dir}"
    RESULT_VARIABLE gen_exit
    OUTPUT_VARIABLE gen_out
    ERROR_VARIABLE gen_err
    ENCODING UTF-8)
if(NOT "${gen_exit}" STREQUAL "0")
    message(FATAL_ERROR "gen_runs.py failed (${gen_exit}): ${gen_out}\n${gen_err}")
endif()

function(run_cli expected_exit)
    execute_process(
        COMMAND "${CLI}" ${ARGN}
        WORKING_DIRECTORY "${work}"
        OUTPUT_VARIABLE stdout_var
        ERROR_VARIABLE stderr_var
        RESULT_VARIABLE actual_exit
        ENCODING UTF-8)
    if(NOT "${actual_exit}" STREQUAL "${expected_exit}")
        message(FATAL_ERROR
            "ddea_diff ${ARGN}: expected exit ${expected_exit}, got ${actual_exit}\nstdout: ${stdout_var}\nstderr: ${stderr_var}")
    endif()
    set(cli_stdout "${stdout_var}" PARENT_SCOPE)
    set(cli_stderr "${stderr_var}" PARENT_SCOPE)
endfunction()

function(run_py expected_exit)
    execute_process(
        COMMAND "${PYTHON}" "${RECALC_SCRIPT}" ${ARGN}
        WORKING_DIRECTORY "${work}"
        OUTPUT_VARIABLE stdout_var
        ERROR_VARIABLE stderr_var
        RESULT_VARIABLE actual_exit
        ENCODING UTF-8)
    if(NOT "${actual_exit}" STREQUAL "${expected_exit}")
        message(FATAL_ERROR
            "recalc_a2.py ${ARGN}: expected exit ${expected_exit}, got ${actual_exit}\nstdout: ${stdout_var}\nstderr: ${stderr_var}")
    endif()
    set(py_stdout "${stdout_var}" PARENT_SCOPE)
endfunction()

# 3. ddea_diff on matching complete runs with --report & --check-metrics -> exit 0
set(pass_report "${work}/pass_report.json")
run_cli(0 "${work}/complete_a" "${work}/complete_b" --json --check-metrics --report "${pass_report}")
if(NOT EXISTS "${pass_report}")
    message(FATAL_ERROR "Missing --report output: ${pass_report}")
endif()
file(READ "${pass_report}" pass_json)
string(JSON rtype GET "${pass_json}" reportType)
string(JSON passed_v GET "${pass_json}" passed)
string(JSON exc_len LENGTH "${pass_json}" exceedances)
if(NOT rtype STREQUAL "ddea.regression/1" OR NOT passed_v OR NOT exc_len EQUAL 0)
    message(FATAL_ERROR "Unexpected pass report: ${pass_json}")
endif()

# 4. ddea_diff on incomplete run -> exit 3 with run.incomplete & evidencePath
set(inc_report "${work}/inc_report.json")
run_cli(3 "${work}/complete_a" "${work}/incomplete" --json --report "${inc_report}")
file(READ "${inc_report}" inc_json)
string(JSON inc_passed GET "${inc_json}" passed)
string(JSON inc_cat GET "${inc_json}" exceedances 0 category)
string(JSON inc_ev GET "${inc_json}" exceedances 0 evidencePath)
if(inc_passed OR NOT inc_cat STREQUAL "run.incomplete" OR inc_ev STREQUAL "")
    message(FATAL_ERROR "Unexpected incomplete report: ${inc_json}")
endif()

# 5. ddea_diff online RMS mismatch (> 1e-4) -> exit 3 with evidencePath
set(rms_report "${work}/rms_report.json")
run_cli(3 "${work}/complete_a" "${work}/rms_bad" --json --check-metrics --rms-recalc-rtol 1e-4 --report "${rms_report}")
file(READ "${rms_report}" rms_json)
string(JSON rms_passed GET "${rms_json}" passed)
string(JSON rms_cat GET "${rms_json}" exceedances 0 category)
string(JSON rms_ev GET "${rms_json}" exceedances 0 evidencePath)
if(rms_passed OR NOT rms_cat STREQUAL "metric.online_rms_recalc_exceeded" OR rms_ev STREQUAL "")
    message(FATAL_ERROR "Unexpected rms mismatch report: ${rms_json}")
endif()

# 6. ddea_diff --metrics --thd-signal on complete_a -> exit 0, THD within 1e-4 of 0.03
run_cli(0 --metrics "${work}/complete_a" --json --check-metrics --thd-signal i_ac --thd-freq 50 --thd-steady-start 0.0 --thd-cycles 10 --thd-max-harmonic 40)
string(JSON m_passed GET "${cli_stdout}" passed)
string(JSON thd_ratio GET "${cli_stdout}" thd i_ac thdRatio)
if(NOT m_passed)
    message(FATAL_ERROR "Expected --metrics passed=true, got: ${cli_stdout}")
endif()
execute_process(
    COMMAND "${PYTHON}" -c "import sys; r = float(sys.argv[1]); assert abs(r - 0.03) <= 1e-4, f'thdRatio={r}'" "${thd_ratio}"
    RESULT_VARIABLE thd_chk)
if(NOT "${thd_chk}" STREQUAL "0")
    message(FATAL_ERROR "Expected thdRatio within 1e-4 of 0.03, got ${thd_ratio}")
endif()

# 7. tools/recalc_a2.py exit codes 0 (pass), 3 (exceedance), 2 (incomplete)
run_py(0 "${work}/complete_a" --json --rms-rtol 1e-4)
string(JSON p_ok GET "${py_stdout}" ok)
if(NOT p_ok)
    message(FATAL_ERROR "recalc_a2.py expected ok=true on complete_a: ${py_stdout}")
endif()

run_py(3 "${work}/rms_bad" --json --rms-rtol 1e-4)
string(JSON b_ok GET "${py_stdout}" ok)
if(b_ok)
    message(FATAL_ERROR "recalc_a2.py expected ok=false on rms_bad: ${py_stdout}")
endif()

run_py(2 "${work}/incomplete" --json)
string(JSON i_ok GET "${py_stdout}" ok)
if(i_ok)
    message(FATAL_ERROR "recalc_a2.py expected ok=false on incomplete: ${py_stdout}")
endif()

# 8. tools/recalc_a2.py rejects pure 1e9 V DC signal in thd with exit code 2 (thd.zero_fundamental)
set(dc_raw "${work}/dc_1e9.raw.json")
set(dc_metrics "${work}/dc_1e9_metrics.json")
execute_process(
    COMMAND "${PYTHON}" -c [=[
import json, sys
raw_path, metrics_path = sys.argv[1], sys.argv[2]
samples = [{"time": k * 0.01, "side": "continuous", "value": 1e9} for k in range(31)]
raw = {
    "schemaVersion": "1.0",
    "exportType": "raw_uncompressed",
    "fixtureId": "dc_1e9",
    "timescale": {"timeUnit": "s", "tickSeconds": 1e-8, "epochSeconds": 0.0},
    "signalDictionary": [{"id": "v_dc", "name": "DC", "quantity": "voltage", "unit": "V", "kind": "analog", "rawSampleCount": len(samples)}],
    "signals": [{"id": "v_dc", "samples": samples}],
    "events": [],
    "statisticalWindow": {"startTime": 0.0, "endTime": 0.3, "integrationMethod": "variable_timestep_trapezoidal"},
    "onlineMetrics": {"v_dc": {"sampleCount": len(samples), "mean": 1e9, "rms": 1e9, "min": 1e9, "max": 1e9}},
}
metrics = {
    "schemaVersion": "1.0",
    "statisticalWindow": {"startTime": 0.0, "endTime": 0.3, "integrationMethod": "variable_timestep_trapezoidal"},
    "signals": {"v_dc": {"sampleCount": len(samples), "mean": 1e9, "rms": 1e9, "min": 1e9, "max": 1e9}},
    "thd": {
        "v_dc": {
            "fundamentalHz": 50.0,
            "steadyStartTime": 0.0,
            "cycleCount": 10,
            "minHarmonic": 2,
            "maxHarmonic": 40,
            "resampleRateHz": 40000.0,
            "fundamentalRms": 1.0,
            "thdRatio": 0.0,
        }
    },
}
open(raw_path, "w", encoding="utf-8").write(json.dumps(raw, indent=2))
open(metrics_path, "w", encoding="utf-8").write(json.dumps(metrics, indent=2))
]=] "${dc_raw}" "${dc_metrics}"
    RESULT_VARIABLE dc_gen_exit)
if(NOT "${dc_gen_exit}" STREQUAL "0")
    message(FATAL_ERROR "Failed generating 1e9 DC fixture")
endif()

run_py(2 "${dc_raw}" --metrics "${dc_metrics}" --json)
string(JSON dc_ok GET "${py_stdout}" ok)
string(JSON dc_code GET "${py_stdout}" errors 0 code)
if(dc_ok OR NOT dc_code STREQUAL "thd.zero_fundamental")
    message(FATAL_ERROR "Expected thd.zero_fundamental on 1e9 DC input, got: ${py_stdout}")
endif()

file(REMOVE_RECURSE "${work}")

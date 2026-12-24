cmake_minimum_required(VERSION 3.24)

if(NOT CLI OR NOT FIXTURE_DIR)
    message(FATAL_ERROR "Usage: -DCLI=<ddea_diff> -DFIXTURE_DIR=<fixtures>")
endif()

string(RANDOM LENGTH 10 suffix)
set(work "${CMAKE_CURRENT_BINARY_DIR}/ddea_diff_cli_${suffix}")
file(REMOVE_RECURSE "${work}")
file(MAKE_DIRECTORY "${work}")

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

# 1. Exit 0: identical runs (--json and text)
run_cli(0 "${FIXTURE_DIR}/b0_buck_reference.json" "${FIXTURE_DIR}/b0_buck_reference.json" --json)
string(JSON ok_val GET "${cli_stdout}" ok)
string(JSON eq_val GET "${cli_stdout}" equivalent)
string(JSON div_found GET "${cli_stdout}" firstDivergence found)
if(NOT ok_val OR NOT eq_val OR div_found)
    message(FATAL_ERROR "Expected equivalent JSON report, got: ${cli_stdout}")
endif()

run_cli(0 "${FIXTURE_DIR}/b0_buck_reference.json" "${FIXTURE_DIR}/b0_buck_reference.json")
string(FIND "${cli_stdout}" "EQUIVALENT: true" eq_pos)
if(eq_pos EQUAL -1)
    message(FATAL_ERROR "Expected 'EQUIVALENT: true' in text output, got:\n${cli_stdout}")
endif()

# 2. Exit 1: CLI usage errors
run_cli(1)
run_cli(1 --unknown-flag)
run_cli(1 "${FIXTURE_DIR}/b0_buck_reference.json" --json)
string(JSON err_ok GET "${cli_stdout}" ok)
string(JSON err_code GET "${cli_stdout}" diagnostics 0 code)
if(err_ok OR NOT err_code STREQUAL "cli.usage")
    message(FATAL_ERROR "Expected cli.usage diagnostic, got: ${cli_stdout}")
endif()
run_cli(1 --export-raw "${FIXTURE_DIR}/v01_rc_analytical.json")
run_cli(1 --export-raw "${FIXTURE_DIR}/v01_rc_analytical.json" --out "${work}/bad.raw.json" --window-start 0.0001)

# 3. Exit 2: Validation / load error with structured diagnostic
file(WRITE "${work}/bad_unit.json" [[{
  "schemaVersion": "1.0",
  "fixtureId": "bad_cli",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_c",
      "name": "Cap",
      "quantity": "voltage",
      "unit": "A",
      "samples": [ { "time": 0.0, "side": "continuous", "value": 1.0 } ]
    }
  ],
  "events": []
}
]])
run_cli(2 "${work}/bad_unit.json" "${FIXTURE_DIR}/v01_rc_analytical.json" --json)
string(JSON d_ok GET "${cli_stdout}" ok)
string(JSON d_code GET "${cli_stdout}" diagnostics 0 code)
string(JSON d_ptr GET "${cli_stdout}" diagnostics 0 pointer)
string(JSON d_sig GET "${cli_stdout}" diagnostics 0 signalId)
string(JSON d_line GET "${cli_stdout}" diagnostics 0 line)
if(d_ok OR NOT d_code STREQUAL "unit.mismatch" OR NOT d_ptr STREQUAL "/signals/0/unit" OR NOT d_sig STREQUAL "v_c" OR d_line LESS 1)
    message(FATAL_ERROR "Unexpected validation diagnostic: ${cli_stdout}")
endif()

# 4. Exit 3: Divergence found (--json and text)
run_cli(3 "${FIXTURE_DIR}/diff_event_diverge_a.json" "${FIXTURE_DIR}/diff_event_diverge_b.json" --json)
string(JSON div_ok GET "${cli_stdout}" ok)
string(JSON div_eq GET "${cli_stdout}" equivalent)
string(JSON div_found GET "${cli_stdout}" firstDivergence found)
string(JSON div_beat GET "${cli_stdout}" firstDivergence beatIndex)
string(JSON div_cat GET "${cli_stdout}" firstDivergence category)
string(JSON div_id GET "${cli_stdout}" firstDivergence baselineEvent stableId)
if(NOT div_ok OR div_eq OR NOT div_found OR NOT div_beat EQUAL 4 OR NOT div_cat STREQUAL "event.register_mismatch" OR NOT div_id STREQUAL "buck/pi/ready")
    message(FATAL_ERROR "Unexpected diff JSON report: ${cli_stdout}")
endif()

run_cli(3 "${FIXTURE_DIR}/diff_event_diverge_a.json" "${FIXTURE_DIR}/diff_event_diverge_b.json")
string(FIND "${cli_stdout}" "FIRST DIVERGENCE" hdr_pos)
string(FIND "${cli_stdout}" "WAVEFORM SUMMARY" wf_pos)
string(FIND "${cli_stdout}" "EQUIVALENT: false" eq_false_pos)
if(hdr_pos EQUAL -1 OR wf_pos EQUAL -1 OR eq_false_pos EQUAL -1 OR wf_pos LESS hdr_pos)
    message(FATAL_ERROR "Unexpected text diff output:\n${cli_stdout}")
endif()

# 5. --export-raw JSON (with narrowed statistical window) and CSV
set(raw_json "${work}/rc_narrow.raw.json")
run_cli(0 --export-raw "${FIXTURE_DIR}/v01_rc_analytical.json" --out "${raw_json}" --window-start 0.0002 --window-end 0.0008)
string(JSON exp_ok GET "${cli_stdout}" ok)
string(JSON exp_type GET "${cli_stdout}" exportType)
string(JSON exp_total GET "${cli_stdout}" totalRawSamples)
if(NOT exp_ok OR NOT exp_type STREQUAL "raw_uncompressed" OR exp_total LESS 250)
    message(FATAL_ERROR "Unexpected export-raw summary: ${cli_stdout}")
endif()
if(NOT EXISTS "${raw_json}")
    message(FATAL_ERROR "Exported raw JSON missing: ${raw_json}")
endif()
file(READ "${raw_json}" raw_body)
string(JSON exported_len LENGTH "${raw_body}" signals 0 samples)
if(NOT exported_len EQUAL exp_total)
    message(FATAL_ERROR "Raw JSON sample count mismatch: exported=${exported_len} vs total=${exp_total}")
endif()

set(raw_csv "${work}/buck.csv")
run_cli(0 --export-raw "${FIXTURE_DIR}/b0_buck_reference.json" --out "${raw_csv}" --format csv)
if(NOT EXISTS "${raw_csv}" OR NOT EXISTS "${work}/buck.meta.json")
    message(FATAL_ERROR "CSV export or .meta.json sidecar missing")
endif()

file(REMOVE_RECURSE "${work}")

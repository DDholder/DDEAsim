cmake_minimum_required(VERSION 3.24)

if(NOT CLI OR NOT FIXTURE_DIR OR NOT SCRIPT OR NOT PYTHON)
    message(FATAL_ERROR "Usage: -DCLI=<ddea_diff> -DFIXTURE_DIR=<fixtures> -DSCRIPT=<recalc_v01.py> -DPYTHON=<python>")
endif()

if(NOT EXISTS "${SCRIPT}")
    message(FATAL_ERROR "Independent recalculation script missing: ${SCRIPT}")
endif()

string(RANDOM LENGTH 10 suffix)
set(work "${CMAKE_CURRENT_BINARY_DIR}/recalc_v01_${suffix}")
file(REMOVE_RECURSE "${work}")
file(MAKE_DIRECTORY "${work}")

function(export_raw fixture_name out_file)
    execute_process(
        COMMAND "${CLI}" --export-raw "${FIXTURE_DIR}/${fixture_name}" --out "${out_file}"
        WORKING_DIRECTORY "${work}"
        OUTPUT_VARIABLE out_var
        ERROR_VARIABLE err_var
        RESULT_VARIABLE rc
        ENCODING UTF-8)
    if(NOT "${rc}" STREQUAL "0")
        message(FATAL_ERROR "Export failed for ${fixture_name} (exit=${rc}): ${out_var}\n${err_var}")
    endif()
endfunction()

function(run_recalc expected_exit target_json)
    execute_process(
        COMMAND "${PYTHON}" "${SCRIPT}" "${target_json}" ${ARGN}
        WORKING_DIRECTORY "${work}"
        OUTPUT_VARIABLE out_var
        ERROR_VARIABLE err_var
        RESULT_VARIABLE rc
        ENCODING UTF-8)
    if(NOT "${rc}" STREQUAL "${expected_exit}")
        message(FATAL_ERROR
            "recalc_v01.py ${target_json} ${ARGN}: expected exit ${expected_exit}, got ${rc}\nstdout: ${out_var}\nstderr: ${err_var}")
    endif()
    set(recalc_stdout "${out_var}" PARENT_SCOPE)
endfunction()

# 1. Positive verification: V01 RC, V01 RL, and B0 Buck reference
set(rc_raw "${work}/v01_rc.raw.json")
set(rl_raw "${work}/v01_rl.raw.json")
set(buck_raw "${work}/b0_buck.raw.json")

export_raw("v01_rc_analytical.json" "${rc_raw}")
export_raw("v01_rl_analytical.json" "${rl_raw}")
export_raw("b0_buck_reference.json" "${buck_raw}")

run_recalc(0 "${rc_raw}" --rtol 1e-5 --v-atol 1e-6 --i-atol 1e-6 --json)
run_recalc(0 "${rl_raw}" --rtol 1e-5 --v-atol 1e-6 --i-atol 1e-6 --json)
run_recalc(0 "${buck_raw}" --json)

# 2. Negative test A: Decimated / non-raw exportType marker must fail with exit 2
file(READ "${rc_raw}" rc_content)
string(JSON decimated_type SET "${rc_content}" exportType "\"decimated_minmax\"")
file(WRITE "${work}/tampered_type.raw.json" "${decimated_type}")
run_recalc(2 "${work}/tampered_type.raw.json")

# 3. Negative test B: Sample array truncated vs signalDictionary.rawSampleCount must fail with exit 2
string(JSON truncated_samples REMOVE "${rc_content}" signals 0 samples 1)
file(WRITE "${work}/tampered_count.raw.json" "${truncated_samples}")
run_recalc(2 "${work}/tampered_count.raw.json")

# 4. Negative test C: Tampered onlineMetrics / analytical threshold must fail with exit 3
string(JSON bad_metric SET "${rc_content}" onlineMetrics v_c mean 0.999)
file(WRITE "${work}/tampered_metric.raw.json" "${bad_metric}")
run_recalc(3 "${work}/tampered_metric.raw.json")

file(REMOVE_RECURSE "${work}")

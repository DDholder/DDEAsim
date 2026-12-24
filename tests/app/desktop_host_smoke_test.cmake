cmake_minimum_required(VERSION 3.24)

if(NOT HOST OR NOT UI_DIR OR NOT FIXTURE)
    message(FATAL_ERROR "Usage: -DHOST=<desktop_host> -DUI_DIR=<ui_dist> -DFIXTURE=<fixture.json> [-DSMOKE_REPORT=<path>]")
endif()

if(NOT EXISTS "${UI_DIR}/index.html")
    message(FATAL_ERROR
        "UI dist not found at '${UI_DIR}/index.html'; run: pnpm --filter @ddea/workbench build")
endif()

if(NOT EXISTS "${FIXTURE}")
    message(FATAL_ERROR "Smoke test fixture not found: ${FIXTURE}")
endif()

string(RANDOM LENGTH 10 suffix)
if(NOT SMOKE_REPORT)
    set(SMOKE_REPORT "${CMAKE_CURRENT_BINARY_DIR}/desktop_host_smoke_${suffix}.json")
endif()
file(REMOVE "${SMOKE_REPORT}")

execute_process(
    COMMAND "${HOST}" --smoke --ui-dir "${UI_DIR}" --fixture "${FIXTURE}" --smoke-report "${SMOKE_REPORT}"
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
        "desktop_host --smoke exited with ${exit_code}\nstdout: ${stdout_var}\nstderr: ${stderr_var}\nsmoke-report: ${report_diag}")
endif()

if(NOT EXISTS "${SMOKE_REPORT}")
    message(FATAL_ERROR "desktop_host --smoke succeeded (exit 0) but did not write smoke report: ${SMOKE_REPORT}")
endif()

file(READ "${SMOKE_REPORT}" report_json)
string(JSON parsed_type ERROR_VARIABLE json_err TYPE "${report_json}")
if(json_err)
    message(FATAL_ERROR "Smoke report is not valid JSON (${json_err}):\n${report_json}")
endif()

string(JSON ok_type ERROR_VARIABLE ok_err TYPE "${report_json}" ok)
if(ok_err OR NOT ok_type STREQUAL "BOOLEAN")
    message(FATAL_ERROR "Smoke report missing boolean 'ok' field (type=${ok_type}, err=${ok_err}):\n${report_json}")
endif()
string(JSON ok_val GET "${report_json}" ok)
if(NOT ok_val)
    message(FATAL_ERROR "Smoke report reported ok=false:\n${report_json}")
endif()

set(_has_scope_rendered FALSE)
string(FIND "${report_json}" "scope.rendered" rendered_pos)
if(NOT rendered_pos EQUAL -1)
    set(_has_scope_rendered TRUE)
endif()
string(JSON sr_type ERROR_VARIABLE sr_err TYPE "${report_json}" scopeRendered)
if(NOT sr_err AND sr_type STREQUAL "BOOLEAN")
    string(JSON sr_val GET "${report_json}" scopeRendered)
    if(sr_val)
        set(_has_scope_rendered TRUE)
    endif()
endif()
if(NOT _has_scope_rendered)
    message(FATAL_ERROR "Smoke report does not confirm 'scope.rendered' or scopeRendered=true:\n${report_json}")
endif()

foreach(num_field IN ITEMS renderedVertexCount rawSampleCount signalCount)
    string(JSON nf_type ERROR_VARIABLE nf_err TYPE "${report_json}" "${num_field}")
    if(nf_err OR NOT nf_type STREQUAL "NUMBER")
        message(FATAL_ERROR "Smoke report missing numeric '${num_field}':\n${report_json}")
    endif()
    string(JSON nf_val GET "${report_json}" "${num_field}")
    if(NOT nf_val GREATER 0)
        message(FATAL_ERROR "Smoke report '${num_field}' must be > 0, got ${nf_val}:\n${report_json}")
    endif()
endforeach()

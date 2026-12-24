cmake_minimum_required(VERSION 3.24)

set(_ddea_app_test_dir "${CMAKE_CURRENT_LIST_DIR}")
set(_ddea_app_test_bin_dir "${CMAKE_CURRENT_BINARY_DIR}")
set(_ddea_source_root "${CMAKE_CURRENT_LIST_DIR}/../..")

foreach(test IN ITEMS fixture_loader diff_engine raw_export run_reader metrics_thd_energy shm_minmax regression)
    add_executable(app_${test}_test "${_ddea_app_test_dir}/${test}_test.cpp")
    target_link_libraries(app_${test}_test PRIVATE ddea_app_core)
    target_compile_definitions(app_${test}_test PRIVATE
        DDEA_SOURCE_DIR="${_ddea_source_root}")
    if(MSVC)
        target_compile_options(app_${test}_test PRIVATE /utf-8)
    endif()
    add_test(NAME app.${test} COMMAND app_${test}_test)
endforeach()

add_test(NAME app.ddea_diff_cli
    COMMAND ${CMAKE_COMMAND}
        "-DCLI=$<TARGET_FILE:ddea_diff>"
        "-DFIXTURE_DIR=${_ddea_app_test_dir}/fixtures"
        -P "${_ddea_app_test_dir}/ddea_diff_cli_test.cmake")

find_package(Python3 QUIET COMPONENTS Interpreter)
if(Python3_Interpreter_FOUND)
    set(_ddea_python_exe "${Python3_EXECUTABLE}")
else()
    find_program(_ddea_python_exe NAMES python python3)
endif()

add_test(NAME app.recalc_v01
    COMMAND ${CMAKE_COMMAND}
        "-DCLI=$<TARGET_FILE:ddea_diff>"
        "-DFIXTURE_DIR=${_ddea_app_test_dir}/fixtures"
        "-DSCRIPT=${_ddea_source_root}/tools/recalc_v01.py"
        "-DPYTHON=${_ddea_python_exe}"
        -P "${_ddea_app_test_dir}/recalc_v01_test.cmake")

# Legacy binary fixtures need only a genuine frozen snapshot, not a worker.
add_executable(app_snapshot_seed snapshot_seed.cpp)
target_link_libraries(app_snapshot_seed PRIVATE ddea_platform)
target_compile_definitions(app_snapshot_seed PRIVATE DDEA_SOURCE_DIR="${_ddea_source_root}")
if(MSVC)
    target_compile_options(app_snapshot_seed PRIVATE /utf-8)
endif()

if(WIN32)
    add_test(NAME app.p2_cli COMMAND "${_ddea_python_exe}"
        "${_ddea_app_test_dir}/p2_cli_test.py" "$<TARGET_FILE:ddea>" "$<TARGET_FILE:ddea_diff>"
        "${_ddea_source_root}/tests/platform/fixtures")
endif()

add_test(NAME app.regression_cli
    COMMAND ${CMAKE_COMMAND}
        "-DCLI=$<TARGET_FILE:ddea_diff>"
        "-DSEED=$<TARGET_FILE:app_snapshot_seed>"
        "-DFIXTURE_DIR=${_ddea_app_test_dir}/fixtures"
        "-DRECALC_SCRIPT=${_ddea_source_root}/tools/recalc_a2.py"
        "-DPYTHON=${_ddea_python_exe}"
        -P "${_ddea_app_test_dir}/regression_cli_test.cmake")

function(_ddea_register_desktop_host_smoke test_dir bin_dir ui_dir python_exe)
    if(TARGET desktop_host AND NOT TEST app.desktop_host_smoke)
        add_test(NAME app.desktop_host_smoke
            COMMAND ${CMAKE_COMMAND}
                "-DHOST=$<TARGET_FILE:desktop_host>"
                "-DUI_DIR=${ui_dir}"
                "-DFIXTURE=${test_dir}/fixtures/b0_buck_reference.json"
                "-DSMOKE_REPORT=${bin_dir}/desktop_host_smoke_report.json"
                -P "${test_dir}/desktop_host_smoke_test.cmake")
    endif()
    if(TARGET desktop_host AND NOT TEST app.desktop_host_a2)
        add_test(NAME app.desktop_host_a2
            COMMAND ${CMAKE_COMMAND}
                "-DHOST=$<TARGET_FILE:desktop_host>"
                "-DSEED=$<TARGET_FILE:app_snapshot_seed>"
                "-DUI_DIR=${ui_dir}"
                "-DPYTHON=${python_exe}"
                "-DSMOKE_REPORT=${bin_dir}/desktop_host_a2_smoke_report.json"
                -P "${test_dir}/desktop_host_a2_test.cmake")
    endif()
endfunction()

set(_ddea_ui_dist_dir "${_ddea_source_root}/ui/packages/workbench/dist")

if(TARGET desktop_host)
    _ddea_register_desktop_host_smoke(
        "${_ddea_app_test_dir}"
        "${_ddea_app_test_bin_dir}"
        "${_ddea_ui_dist_dir}"
        "${_ddea_python_exe}")
else()
    cmake_language(EVAL CODE
        "cmake_language(DEFER DIRECTORY \"${CMAKE_SOURCE_DIR}\" CALL _ddea_register_desktop_host_smoke \"${_ddea_app_test_dir}\" \"${_ddea_app_test_bin_dir}\" \"${_ddea_ui_dist_dir}\" \"${_ddea_python_exe}\")")
endif()

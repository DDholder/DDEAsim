find_package(Python3 REQUIRED COMPONENTS Interpreter)
add_executable(g1_variants variants.cpp)
target_link_libraries(g1_variants PRIVATE ddea_g1 ddea_app_core ddea_kernel_project ddea_g1_control)
target_compile_options(g1_variants PRIVATE /W4 /utf-8)
set(desktop_args)
if(TARGET desktop_host)
    set(desktop_args --host "$<TARGET_FILE:desktop_host>" --ui "${PROJECT_SOURCE_DIR}/ui/packages/workbench/dist")
endif()
add_test(NAME g1.joint COMMAND "${Python3_EXECUTABLE}" -B "${CMAKE_CURRENT_SOURCE_DIR}/joint.py"
    --cli "$<TARGET_FILE:ddea>" --diff "$<TARGET_FILE:ddea_diff>" --variants "$<TARGET_FILE:g1_variants>"
    ${desktop_args})
set_tests_properties(g1.joint PROPERTIES TIMEOUT 900 LABELS integration RUN_SERIAL TRUE)
add_test(NAME g1.reference COMMAND "${Python3_EXECUTABLE}" -B
    "${CMAKE_CURRENT_SOURCE_DIR}/../reference/verify.py" --self-test)

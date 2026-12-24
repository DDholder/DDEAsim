add_library(ddea_g1_control STATIC controller.cpp)
target_include_directories(ddea_g1_control PUBLIC "${CMAKE_CURRENT_SOURCE_DIR}")
target_compile_features(ddea_g1_control PUBLIC cxx_std_20)
target_link_libraries(ddea_g1_control PRIVATE ddea_control)

if(WIN32 AND MSVC AND CMAKE_CXX_COMPILER_ARCHITECTURE_ID STREQUAL "x64")
    enable_language(C)
    add_library(ddea_g1_firmware MODULE firmware.c)
    target_compile_features(ddea_g1_firmware PRIVATE c_std_11)
    # Match the worker's default directory, including only the configuration
    # subdirectory that multi-config generators themselves append.
    get_target_property(worker_dir ddea_worker BINARY_DIR)
    set_target_properties(ddea_g1_firmware PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY "${worker_dir}" RUNTIME_OUTPUT_DIRECTORY "${worker_dir}")

    # Derive the pin on linking this target only, never from a runtime path
    # supplied to the controller or by re-hashing on every incremental build.
    set(pin_dir "${CMAKE_CURRENT_BINARY_DIR}/pin/$<CONFIG>")
    add_custom_command(TARGET ddea_g1_firmware POST_BUILD
        BYPRODUCTS "${pin_dir}/firmware_pin.cpp"
        COMMAND "${CMAKE_COMMAND}" "-DDLL=$<TARGET_FILE:ddea_g1_firmware>" "-DOUT=${pin_dir}"
                -P "${CMAKE_CURRENT_SOURCE_DIR}/pin.cmake" VERBATIM)
    add_dependencies(ddea_g1_control ddea_g1_firmware)
    target_sources(ddea_g1_control PRIVATE "${pin_dir}/firmware_pin.cpp")
    target_compile_definitions(ddea_g1_control PRIVATE DDEA_G1_NATIVE)
    target_link_libraries(ddea_g1_control PRIVATE ddea_platform)
endif()

if(BUILD_TESTING)
    set(test_dir "${CMAKE_CURRENT_SOURCE_DIR}/../../../tests/g1/control")
    add_executable(g1_controller_test "${test_dir}/controller_test.cpp")
    target_link_libraries(g1_controller_test PRIVATE ddea_g1_control)
    add_test(NAME g1.controller COMMAND g1_controller_test)
    if(TARGET ddea_g1_firmware)
        set_target_properties(g1_controller_test PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${worker_dir}")
        target_compile_definitions(g1_controller_test PRIVATE DDEA_G1_NATIVE)
        add_test(NAME g1.firmware_pin COMMAND "${CMAKE_COMMAND}"
            "-DTEST_EXE=$<TARGET_FILE:g1_controller_test>" "-DDLL=$<TARGET_FILE:ddea_g1_firmware>"
            "-DSCRATCH=${CMAKE_CURRENT_BINARY_DIR}/tamper/$<CONFIG>" -P "${test_dir}/tamper.cmake")
    endif()
endif()

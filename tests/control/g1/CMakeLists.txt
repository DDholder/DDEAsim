# Compile the fixture with a C compiler, not as part of the C++ adapter.
enable_language(C)
add_library(g1_pi STATIC firmware.c)
target_compile_features(g1_pi PRIVATE c_std_11)

foreach(test IN ITEMS reference firmware metrics open closed)
    add_executable(control_g1_${test} ${test}_test.cpp)
    target_compile_features(control_g1_${test} PRIVATE cxx_std_20)
    if(MSVC)
        target_compile_options(control_g1_${test} PRIVATE /W4 /utf-8)
    else()
        target_compile_options(control_g1_${test} PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME control.g1.${test} COMMAND control_g1_${test})
endforeach()
target_link_libraries(control_g1_firmware PRIVATE g1_pi ddea_control)
target_link_libraries(control_g1_open PRIVATE ddea_kernel)
target_link_libraries(control_g1_closed PRIVATE g1_pi ddea_kernel ddea_control)

# CTest fixtures enforce success (not just completion), even with -j or -R.
set_tests_properties(control.g1.reference PROPERTIES FIXTURES_SETUP g1_analytic)
set_tests_properties(control.g1.open PROPERTIES FIXTURES_REQUIRED g1_analytic FIXTURES_SETUP g1_open)
set_tests_properties(control.g1.metrics control.g1.firmware PROPERTIES FIXTURES_SETUP g1_components)
set_tests_properties(control.g1.closed PROPERTIES FIXTURES_REQUIRED "g1_open;g1_components")

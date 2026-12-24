cmake_minimum_required(VERSION 3.24)
if(CMAKE_CURRENT_SOURCE_DIR STREQUAL CMAKE_SOURCE_DIR)
    project(DDEAControl LANGUAGES CXX)
    include(CTest)
endif()

add_library(ddea_control STATIC
    src/adc.cpp
    src/cblock.cpp
    src/channel.cpp
    src/clock.cpp
    src/counter.cpp
    src/graph.cpp
    src/isr.cpp
    src/pi.cpp
    src/plan.cpp
    src/pwm.cpp)
target_include_directories(ddea_control PUBLIC include)
target_compile_features(ddea_control PUBLIC cxx_std_20)
if(MSVC)
    target_compile_options(ddea_control PRIVATE /W4 /utf-8)
else()
    target_compile_options(ddea_control PRIVATE -Wall -Wextra -Wpedantic)
endif()

# Keep the standalone control runtime independent of project parsing and JSON.
if(TARGET ddea_platform)
    add_library(ddea_control_project STATIC src/project_ports.cpp)
    target_link_libraries(ddea_control_project PUBLIC ddea_control ddea_platform)
endif()

if(BUILD_TESTING)
    foreach(test IN ITEMS graph clock pi counter plan adc cblock isr pwm channel)
        add_executable(control_${test}_test ../../tests/control/${test}_test.cpp)
        target_link_libraries(control_${test}_test PRIVATE ddea_control)
        add_test(NAME control.${test} COMMAND control_${test}_test)
    endforeach()
    if(TARGET ddea_control_project)
        add_executable(control_project_ports_test ../../tests/control/project_ports_test.cpp)
        target_link_libraries(control_project_ports_test PRIVATE ddea_control_project)
        add_test(NAME control.project_ports COMMAND control_project_ports_test
            "${CMAKE_CURRENT_SOURCE_DIR}/../../tests/platform/fixtures/pi.ddea")
    endif()
endif()

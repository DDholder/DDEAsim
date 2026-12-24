cmake_minimum_required(VERSION 3.24)
if(CMAKE_CURRENT_SOURCE_DIR STREQUAL CMAKE_SOURCE_DIR)
    project(DDEAKernel LANGUAGES CXX)
    include(CTest)
endif()

find_package(Eigen3 3.4 QUIET CONFIG)
if(NOT TARGET Eigen3::Eigen)
    include(FetchContent)
    # Use just the headers; do not import Eigen's project, tests or install rules.
    FetchContent_Declare(eigen
        URL https://gitlab.com/libeigen/eigen/-/archive/3.4.0/eigen-3.4.0.tar.gz
        URL_HASH SHA256=8586084f71f9bde545ee7fa6d00288b264a2b7ac3607b974e54d13e7162c1c72
        SOURCE_SUBDIR headers_only)
    FetchContent_MakeAvailable(eigen)
    add_library(Eigen3::Eigen INTERFACE IMPORTED)
    target_include_directories(Eigen3::Eigen SYSTEM INTERFACE "${eigen_SOURCE_DIR}")
endif()

add_library(ddea_kernel STATIC
    src/bracket.cpp
    src/circuit.cpp
    src/constraints.cpp
    src/devices.cpp
    src/events.cpp
    src/initial.cpp
    src/resolve.cpp
    src/solver.cpp
    src/stepper.cpp
    src/switching.cpp
    src/transient.cpp)
target_include_directories(ddea_kernel PUBLIC include)
target_link_libraries(ddea_kernel PUBLIC Eigen3::Eigen)
target_compile_features(ddea_kernel PUBLIC cxx_std_20)
if(MSVC)
    target_compile_options(ddea_kernel PRIVATE /W4 /utf-8 /bigobj)
else()
    target_compile_options(ddea_kernel PRIVATE -Wall -Wextra -Wpedantic)
endif()

# Keep the numerical core independent of filesystem, JSON and project loading.
if(TARGET ddea_platform)
    add_library(ddea_kernel_project STATIC src/project.cpp)
    target_link_libraries(ddea_kernel_project PUBLIC ddea_kernel ddea_platform)
    if(MSVC)
        target_compile_options(ddea_kernel_project PRIVATE /W4 /utf-8)
    endif()
endif()

if(BUILD_TESTING)
    foreach(test IN ITEMS circuit solver initial stepper v01 devices bracket resolve events switching transient)
        add_executable(kernel_${test}_test ../../tests/kernel/${test}_test.cpp)
        target_link_libraries(kernel_${test}_test PRIVATE ddea_kernel)
        add_test(NAME kernel.${test} COMMAND kernel_${test}_test)
    endforeach()
    if(TARGET ddea_kernel_project)
        set(test_dir "${CMAKE_CURRENT_SOURCE_DIR}/../../tests")
        add_executable(kernel_project_test "${test_dir}/kernel/project_test.cpp")
        target_link_libraries(kernel_project_test PRIVATE ddea_kernel_project)
        target_compile_definitions(kernel_project_test PRIVATE DDEA_FIXTURES="${test_dir}/platform/fixtures")
        add_test(NAME kernel.project COMMAND kernel_project_test)
        add_executable(kernel_v02_test "${test_dir}/kernel/v02_test.cpp")
        target_link_libraries(kernel_v02_test PRIVATE ddea_kernel_project)
        target_compile_definitions(kernel_v02_test PRIVATE DDEA_V02="${test_dir}/kernel/fixtures"
            DDEA_FIXTURES="${test_dir}/platform/fixtures")
        add_test(NAME kernel.v02 COMMAND kernel_v02_test)
    endif()
    add_executable(trbdf2_reference ../../docs/review/trbdf2_check.cpp)
    target_compile_features(trbdf2_reference PRIVATE cxx_std_17)
    add_test(NAME reference.trbdf2 COMMAND trbdf2_reference)
endif()

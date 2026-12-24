cmake_minimum_required(VERSION 3.24)
if(CMAKE_CURRENT_SOURCE_DIR STREQUAL CMAKE_SOURCE_DIR)
    project(DDEAAppCore LANGUAGES CXX)
    include(CTest)
endif()

add_library(ddea_app_core STATIC
    src/waveform.cpp
    src/fixture_loader.cpp
    src/diff_engine.cpp
    src/metrics.cpp
    src/raw_export.cpp
    src/run_reader.cpp
    src/shm_consumer.cpp
    src/minmax_envelope.cpp
    src/regression.cpp)
target_include_directories(ddea_app_core PUBLIC include)
target_compile_features(ddea_app_core PUBLIC cxx_std_20)
target_link_libraries(ddea_app_core PUBLIC ddea_platform nlohmann_json::nlohmann_json)

if(MSVC)
    target_compile_options(ddea_app_core PRIVATE /W4 /utf-8)
else()
    target_compile_options(ddea_app_core PRIVATE -Wall -Wextra -Wpedantic)
endif()

if(BUILD_TESTING AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/../../tests/app/CMakeLists.txt")
    add_subdirectory(../../tests/app "${CMAKE_CURRENT_BINARY_DIR}/tests_app")
endif()

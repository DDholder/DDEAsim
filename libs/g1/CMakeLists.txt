add_library(ddea_g1 STATIC buck.cpp)
target_include_directories(ddea_g1 PUBLIC "${CMAKE_CURRENT_SOURCE_DIR}")
target_link_libraries(ddea_g1 PUBLIC ddea_platform PRIVATE ddea_kernel_project ddea_g1_control)
target_compile_options(ddea_g1 PRIVATE /W4 /utf-8 /bigobj)

# The CLI only transports the verified snapshot. Simulation and native code
# stay in the isolated worker; keep the standalone platform build usable.
target_link_libraries(ddea_worker PRIVATE ddea_g1)
target_compile_definitions(ddea_worker PRIVATE DDEA_G1=1)
target_compile_definitions(ddea PRIVATE DDEA_G1=1)

if(BUILD_TESTING)
    add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/../../tests/g1/acceptance" "${CMAKE_CURRENT_BINARY_DIR}/acceptance")
endif()

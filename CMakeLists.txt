cmake_minimum_required(VERSION 3.24)
project(DDEAsim LANGUAGES CXX)

include(CTest)
add_subdirectory(libs/platform)
add_subdirectory(libs/kernel)
add_subdirectory(libs/control)

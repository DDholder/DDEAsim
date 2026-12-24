cmake_minimum_required(VERSION 3.24)
project(DDEAsim LANGUAGES CXX)

include(CTest)
add_subdirectory(libs/kernel)
add_subdirectory(libs/platform)
add_subdirectory(libs/control)
add_subdirectory(libs/app_core)
add_subdirectory(apps/ddea_diff)

option(DDEA_BUILD_DESKTOP_HOST "Build Win32/WebView2 desktop_host" ON)
if(WIN32 AND MSVC AND DDEA_BUILD_DESKTOP_HOST)
    add_subdirectory(apps/desktop_host)
endif()

cmake_minimum_required(VERSION 3.24)

include(FetchContent)

FetchContent_Declare(
    webview2
    URL https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/1.0.4402.50/microsoft.web.webview2.1.0.4402.50.nupkg
    URL_HASH SHA256=ce932a5fc2e49a050839434eec3d31f8ff0b7cb8e2ffcc79cb541b256f4b1f2b
    DOWNLOAD_NAME Microsoft.Web.WebView2.1.0.4402.50.zip
    DOWNLOAD_EXTRACT_TIMESTAMP TRUE
)
FetchContent_MakeAvailable(webview2)

set(DDEA_WEBVIEW2_INCLUDE_DIR "${webview2_SOURCE_DIR}/build/native/include")
set(DDEA_WEBVIEW2_STATIC_LIB "${webview2_SOURCE_DIR}/build/native/x64/WebView2LoaderStatic.lib")

if(NOT EXISTS "${DDEA_WEBVIEW2_INCLUDE_DIR}/WebView2.h")
    message(FATAL_ERROR "WebView2.h not found under ${DDEA_WEBVIEW2_INCLUDE_DIR}")
endif()
if(NOT EXISTS "${DDEA_WEBVIEW2_STATIC_LIB}")
    message(FATAL_ERROR "WebView2LoaderStatic.lib not found at ${DDEA_WEBVIEW2_STATIC_LIB}")
endif()

add_executable(desktop_host WIN32
    src/main.cpp
    src/host_window.hpp
    src/host_window.cpp
    src/bridge_protocol.hpp
    src/bridge_protocol.cpp
)

target_include_directories(desktop_host PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/src"
    "${DDEA_WEBVIEW2_INCLUDE_DIR}"
)

target_compile_features(desktop_host PRIVATE cxx_std_20)
target_compile_definitions(desktop_host PRIVATE
    UNICODE
    _UNICODE
    NOMINMAX
    WIN32_LEAN_AND_MEAN
)
target_compile_options(desktop_host PRIVATE /W4 /utf-8)

target_link_libraries(desktop_host PRIVATE
    ddea_app_core
    "${DDEA_WEBVIEW2_STATIC_LIB}"
    ole32
    oleaut32
    shlwapi
    comdlg32
    user32
    gdi32
    shell32
    version
    advapi32
)

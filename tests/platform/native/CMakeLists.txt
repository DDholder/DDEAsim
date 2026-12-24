# A test binary, never linked into ddea or the product worker. Embed the exact
# compiler identity and fixture templates at configure time; no runtime source,
# compiler arguments or library names are accepted from a project or a caller.
set(abi_version 1)
configure_file(abi.h.in abi.h @ONLY)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS fixture.c)
file(READ "${CMAKE_CURRENT_SOURCE_DIR}/fixture.c" fixture)
file(READ "${CMAKE_CURRENT_BINARY_DIR}/abi.h" interface)
get_filename_component(tools "${CMAKE_CXX_COMPILER}" DIRECTORY)
file(SHA256 "${tools}/cl.exe" compiler_hash)
file(SHA256 "${tools}/link.exe" linker_hash)
file(CONFIGURE OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/templates.hpp" CONTENT [=[
constexpr wchar_t tools[] = LR"path(@tools@)path";
constexpr char compiler_hash[] = "@compiler_hash@";
constexpr char linker_hash[] = "@linker_hash@";
constexpr char compiler_version[] = "MSVC @CMAKE_CXX_COMPILER_VERSION@";
constexpr char architecture[] = "@CMAKE_CXX_COMPILER_ARCHITECTURE_ID@";
constexpr char source[] = R"fixture(@fixture@)fixture";
constexpr char generated[] = R"fixture(@interface@)fixture";
]=] @ONLY)

add_executable(platform_native_test native_test.cpp)
set_property(SOURCE native_test.cpp APPEND PROPERTY OBJECT_DEPENDS
    "${CMAKE_CURRENT_BINARY_DIR}/abi.h" "${CMAKE_CURRENT_BINARY_DIR}/templates.hpp")
target_include_directories(platform_native_test PRIVATE "${CMAKE_CURRENT_BINARY_DIR}")
target_link_libraries(platform_native_test PRIVATE ddea_platform)
target_compile_options(platform_native_test PRIVATE /W4 /utf-8)
add_test(NAME platform.native COMMAND platform_native_test)
set_tests_properties(platform.native PROPERTIES TIMEOUT 90)

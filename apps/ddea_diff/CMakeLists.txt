add_executable(ddea_diff main.cpp)
target_link_libraries(ddea_diff PRIVATE ddea_app_core)

if(MSVC)
    target_compile_options(ddea_diff PRIVATE /W4 /utf-8)
else()
    target_compile_options(ddea_diff PRIVATE -Wall -Wextra -Wpedantic)
endif()

if(MINGW)
    target_link_options(ddea_diff PRIVATE -municode)
endif()

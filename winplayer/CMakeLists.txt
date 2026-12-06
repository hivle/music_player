cmake_minimum_required(VERSION 3.16)
project(winplayer C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
if(NOT CMAKE_BUILD_TYPE)
    set(CMAKE_BUILD_TYPE Release)
endif()

set(THIRD_PARTY ${CMAKE_CURRENT_SOURCE_DIR}/../third_party)

# ---------------------------------------------------------------------------
# TagLib: find_package (vcpkg / TagLib 2.x config), else pkg-config.
# Static TagLib on Windows needs TAGLIB_STATIC (set by build-mingw.sh).
# ---------------------------------------------------------------------------
find_package(TagLib CONFIG QUIET)
if(NOT TagLib_FOUND)
    find_package(PkgConfig QUIET)
    if(PkgConfig_FOUND)
        pkg_check_modules(TAGLIB taglib)
    endif()
endif()
if(NOT (TARGET TagLib::tag OR TAGLIB_FOUND))
    message(FATAL_ERROR "TagLib not found (Linux: apt install libtag1-dev; Windows: vcpkg install taglib, or scripts/build-mingw.sh)")
endif()

# ---------------------------------------------------------------------------
# Core (portable)
# ---------------------------------------------------------------------------
file(GLOB WP_CORE_SRC CONFIGURE_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/core/*.cpp)
add_library(wp_core STATIC ${WP_CORE_SRC})
target_include_directories(wp_core PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/core ${THIRD_PARTY})
if(TARGET TagLib::tag)
    target_link_libraries(wp_core PUBLIC TagLib::tag)
else()
    target_include_directories(wp_core PUBLIC ${TAGLIB_INCLUDE_DIRS})
    target_link_directories(wp_core PUBLIC ${TAGLIB_LIBRARY_DIRS})
    target_link_libraries(wp_core PUBLIC ${TAGLIB_LIBRARIES})
endif()
if(WIN32)
    target_compile_definitions(wp_core PUBLIC UNICODE _UNICODE WIN32_LEAN_AND_MEAN NOMINMAX)
    target_link_libraries(wp_core PUBLIC mfplat mfreadwrite mfuuid ole32 propsys shlwapi)
else()
    find_package(Threads REQUIRED)
    target_link_libraries(wp_core PUBLIC Threads::Threads dl m)
endif()
if(MSVC)
    target_compile_options(wp_core PRIVATE /W4 /utf-8)
else()
    target_compile_options(wp_core PRIVATE -Wall -Wextra -Wno-unused-parameter)
endif()

# ---------------------------------------------------------------------------
# Windows GUI
# ---------------------------------------------------------------------------
if(WIN32)
    file(GLOB WP_WIN_SRC CONFIGURE_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/win/*.cpp)
    set(WP_RC ${CMAKE_CURRENT_SOURCE_DIR}/win/resources.rc)
    if(NOT EXISTS ${WP_RC})
        set(WP_RC "")
    endif()
    add_executable(WinPlayer WIN32 ${WP_WIN_SRC} ${WP_RC})
    target_link_libraries(WinPlayer PRIVATE wp_core
        d2d1 dwrite windowscodecs dwmapi uxtheme comctl32 shell32 shlwapi ole32 oleaut32
        uuid runtimeobject winmm imm32 user32 gdi32 advapi32 comdlg32 avrt)
    if(MSVC)
        target_compile_options(WinPlayer PRIVATE /W4 /utf-8)
    else()
        target_compile_options(WinPlayer PRIVATE -Wall -Wextra -Wno-unused-parameter -municode)
        target_link_options(WinPlayer PRIVATE -municode)
    endif()
endif()

# ---------------------------------------------------------------------------
# Tests (one executable per tests/test_*.cpp). Built on non-Windows hosts.
# ---------------------------------------------------------------------------
option(WP_BUILD_TESTS "Build unit tests" ${UNIX})
if(WP_BUILD_TESTS)
    enable_testing()
    file(GLOB WP_TESTS CONFIGURE_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/tests/test_*.cpp)
    foreach(t ${WP_TESTS})
        get_filename_component(n ${t} NAME_WE)
        add_executable(${n} ${t})
        target_link_libraries(${n} PRIVATE wp_core)
        target_include_directories(${n} PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/tests)
        add_test(NAME ${n} COMMAND ${n} WORKING_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR})
    endforeach()
endif()

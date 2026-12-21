cmake_minimum_required(VERSION 3.16)
project(n3k0_voice_changer VERSION 3.0.2 LANGUAGES C)

option(N3K0_BUILD_LIB "Build reentrant libn3k0dsp static library" ON)
option(N3K0_BUILD_CLAP "Build N3K0 Voice Changer CLAP audio plugin" ON)
option(N3K0_MARCH_V2 "Target x86-64-v2 (SSE4.2 / POPCNT)" OFF)

set(CMAKE_C_STANDARD 11)
find_package(Threads REQUIRED)

if(MSVC)
    message(FATAL_ERROR
        "MSVC is not supported (N3K0 uses POSIX pthreads and GCC/Clang __atomic builtins). "
        "On Windows, build with MSYS2 UCRT64 (MinGW-w64 GCC) via -G \"MinGW Makefiles\" or ./build_win.sh.")
endif()

set(N3K0_COMMON_FLAGS "")
if(CMAKE_C_COMPILER_ID MATCHES "GNU|Clang")
    set(N3K0_COMMON_FLAGS -O3 -ftree-vectorize -Wall -Wextra)
    if(N3K0_MARCH_V2 AND CMAKE_SYSTEM_PROCESSOR MATCHES "x86_64|AMD64")
        list(APPEND N3K0_COMMON_FLAGS -march=x86-64-v2)
    endif()
endif()

# 1. Standalone realtime DSP engine executable
add_executable(voicechanger_engine voicechanger_engine.c)
target_include_directories(voicechanger_engine SYSTEM PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/third_party)
target_compile_options(voicechanger_engine PRIVATE ${N3K0_COMMON_FLAGS})
target_link_libraries(voicechanger_engine PRIVATE Threads::Threads)
if(NOT MSVC)
    target_link_libraries(voicechanger_engine PRIVATE m)
endif()
if(WIN32)
    target_compile_definitions(voicechanger_engine PRIVATE WIN32_LEAN_AND_MEAN)
    target_link_libraries(voicechanger_engine PRIVATE ole32 winmm ksuser shell32 uuid)
elseif(UNIX AND NOT APPLE)
    target_link_libraries(voicechanger_engine PRIVATE dl)
endif()

# 2. Reentrant C DSP library (libn3k0dsp)
if(N3K0_BUILD_LIB)
    add_library(n3k0dsp STATIC src/n3k0_dsp.c)
    set_target_properties(n3k0dsp PROPERTIES POSITION_INDEPENDENT_CODE ON)
    target_include_directories(n3k0dsp SYSTEM PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/third_party)
    target_include_directories(n3k0dsp PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/src)
    target_compile_options(n3k0dsp PRIVATE ${N3K0_COMMON_FLAGS})
    target_link_libraries(n3k0dsp PUBLIC Threads::Threads)
    if(NOT MSVC)
        target_link_libraries(n3k0dsp PUBLIC m)
    endif()
    if(WIN32)
        target_compile_definitions(n3k0dsp PRIVATE WIN32_LEAN_AND_MEAN)
    elseif(UNIX AND NOT APPLE)
        target_link_libraries(n3k0dsp PUBLIC dl)
    endif()
endif()

# 3. CLAP 1.x DAW / OBS / PipeWire audio plugin
if(N3K0_BUILD_CLAP AND N3K0_BUILD_LIB)
    add_library(n3k0_clap MODULE plugins/clap/n3k0_clap.c)
    set_target_properties(n3k0_clap PROPERTIES
        PREFIX ""
        OUTPUT_NAME "N3K0VoiceChanger"
        SUFFIX ".clap"
    )
    target_compile_options(n3k0_clap PRIVATE ${N3K0_COMMON_FLAGS})
    target_link_libraries(n3k0_clap PRIVATE n3k0dsp)
endif()

cmake_minimum_required(VERSION 3.16)
project(n3k0_voice_changer VERSION 5.1.0 LANGUAGES C)

if(APPLE)
    option(N3K0_BUILD_ENGINE "Build standalone realtime DSP engine (Linux/Windows only)" OFF)
else()
    option(N3K0_BUILD_ENGINE "Build standalone realtime DSP engine (Linux/Windows only)" ON)
endif()
option(N3K0_BUILD_LIB "Build reentrant Pure-DSP libn3k0dsp static library" ON)
option(N3K0_BUILD_CLAP "Build N3K0 Voice Changer CLAP audio plugin" ON)
option(N3K0_MARCH_V2 "Target x86-64-v2 (SSE4.2 / POPCNT)" OFF)
option(N3K0_REQUIRE_AEC "Fail Windows configure if webrtc-audio-processing-1 is not found" OFF)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_EXTENSIONS ON)
find_package(Threads REQUIRED)

if(MSVC)
    message(FATAL_ERROR
        "MSVC is not supported (N3K0 uses POSIX pthreads and GCC/Clang __atomic builtins). "
        "On Windows, build with MSYS2 UCRT64 (MinGW-w64 GCC) via -G \"MinGW Makefiles\" or ./build_win.sh.")
endif()

set(N3K0_COMMON_FLAGS "")
if(CMAKE_C_COMPILER_ID MATCHES "GNU|Clang")
    set(N3K0_COMMON_FLAGS -O3 -ftree-vectorize -Wall -Wextra -Wundef)
    if(N3K0_MARCH_V2 AND CMAKE_SYSTEM_PROCESSOR MATCHES "x86_64|AMD64")
        list(APPEND N3K0_COMMON_FLAGS -march=x86-64-v2)
    endif()
endif()

# Load canonical C11 translation unit manifest (`scripts/c_sources.env`)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/scripts/c_sources.env")
file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/scripts/c_sources.env" _N3K0_ENV_LINES)
foreach(_line IN LISTS _N3K0_ENV_LINES)
    if(_line MATCHES "^(N3K0_[A-Z0-9_]+)=\"([^\"]*)\"$")
        separate_arguments(_vals UNIX_COMMAND "${CMAKE_MATCH_2}")
        set(${CMAKE_MATCH_1} ${_vals})
    endif()
endforeach()

# 1. Standalone modular realtime DSP engine executable (Linux PipeWire/PulseAudio & Windows WASAPI)
if(N3K0_BUILD_ENGINE)
    set(N3K0_ENGINE_SRCS
        ${N3K0_DSP_CORE_SRCS}
        ${N3K0_NEURAL_SRCS}
        ${N3K0_SESSION_SRCS}
        ${N3K0_CLI_SRCS}
    )
    set(N3K0_WIN_AEC OFF)
    if(WIN32)
        list(APPEND N3K0_ENGINE_SRCS ${N3K0_WIN_SRCS})
        find_package(PkgConfig QUIET)
        if(PkgConfig_FOUND)
            pkg_check_modules(WEBRTC_AEC QUIET IMPORTED_TARGET webrtc-audio-processing-1)
            if(WEBRTC_AEC_FOUND)
                enable_language(CXX)
                list(APPEND N3K0_ENGINE_SRCS ${N3K0_WIN_AEC_SRCS})
                set(N3K0_WIN_AEC ON)
            elseif(N3K0_REQUIRE_AEC)
                message(FATAL_ERROR "N3K0_REQUIRE_AEC=ON but pkg-config did not find webrtc-audio-processing-1")
            endif()
        elseif(N3K0_REQUIRE_AEC)
            message(FATAL_ERROR "N3K0_REQUIRE_AEC=ON but pkg-config was not found")
        endif()
    else()
        list(APPEND N3K0_ENGINE_SRCS ${N3K0_LINUX_SRCS})
    endif()
    add_executable(voicechanger_engine ${N3K0_ENGINE_SRCS})
    target_include_directories(voicechanger_engine PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_include_directories(voicechanger_engine SYSTEM PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/third_party)
    target_compile_options(voicechanger_engine PRIVATE ${N3K0_COMMON_FLAGS})
    target_link_libraries(voicechanger_engine PRIVATE Threads::Threads)
    if(NOT MSVC)
        target_link_libraries(voicechanger_engine PRIVATE m)
    endif()
    if(WIN32)
        target_compile_definitions(voicechanger_engine PRIVATE WIN32_LEAN_AND_MEAN)
        if(N3K0_WIN_AEC)
            set_source_files_properties(${N3K0_WIN_AEC_SRCS} PROPERTIES COMPILE_OPTIONS "-std=c++17")
            target_compile_definitions(voicechanger_engine PRIVATE N3K0_HAVE_AEC=1)
            target_link_libraries(voicechanger_engine PRIVATE PkgConfig::WEBRTC_AEC)
        endif()
        target_link_libraries(voicechanger_engine PRIVATE ole32 winmm ksuser shell32 uuid)
    elseif(UNIX AND NOT APPLE)
        target_link_libraries(voicechanger_engine PRIVATE dl)
    endif()
endif()

# 2. Reentrant Pure-DSP C library (libn3k0dsp — zero ORT/RVC dependencies)
if(N3K0_BUILD_LIB)
    add_library(n3k0dsp STATIC ${N3K0_CLAP_LIB_SRCS})
    set_target_properties(n3k0dsp PROPERTIES
        POSITION_INDEPENDENT_CODE ON
        C_VISIBILITY_PRESET hidden
    )
    target_compile_definitions(n3k0dsp PRIVATE N3K0_DSP_PURE_ONLY=1)
    target_include_directories(n3k0dsp PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_include_directories(n3k0dsp SYSTEM PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/third_party)
    target_include_directories(n3k0dsp PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/src)
    target_compile_options(n3k0dsp PRIVATE ${N3K0_COMMON_FLAGS})
    if(MINGW)
        target_link_libraries(n3k0dsp PUBLIC -Wl,-Bstatic,-l:libwinpthread.a,-Bdynamic)
    else()
        target_link_libraries(n3k0dsp PUBLIC Threads::Threads)
    endif()
    if(NOT MSVC)
        target_link_libraries(n3k0dsp PUBLIC m)
    endif()
    if(WIN32)
        target_compile_definitions(n3k0dsp PRIVATE WIN32_LEAN_AND_MEAN)
    endif()
endif()

# 3. CLAP 1.2 DAW / OBS / PipeWire audio plugin (exports clap_entry ONLY; universal SR)
if(N3K0_BUILD_CLAP AND N3K0_BUILD_LIB)
    add_library(n3k0_clap MODULE ${N3K0_CLAP_PLUGIN_SRCS})
    set_target_properties(n3k0_clap PROPERTIES C_VISIBILITY_PRESET hidden)
    target_compile_definitions(n3k0_clap PRIVATE N3K0_VERSION="${PROJECT_VERSION}")
    if(APPLE)
        set_target_properties(n3k0_clap PROPERTIES
            BUNDLE TRUE
            BUNDLE_EXTENSION "clap"
            OUTPUT_NAME "N3K0VoiceChanger"
            MACOSX_BUNDLE_GUI_IDENTIFIER "com.n3k0.voice-changer"
            MACOSX_BUNDLE_BUNDLE_VERSION "${PROJECT_VERSION}"
            MACOSX_BUNDLE_SHORT_VERSION_STRING "${PROJECT_VERSION}"
        )
    else()
        set_target_properties(n3k0_clap PROPERTIES
            PREFIX ""
            OUTPUT_NAME "N3K0VoiceChanger"
            SUFFIX ".clap"
        )
    endif()
    target_compile_options(n3k0_clap PRIVATE ${N3K0_COMMON_FLAGS})
    target_link_libraries(n3k0_clap PRIVATE n3k0dsp)
    if(MINGW)
        target_link_options(n3k0_clap PRIVATE -static-libgcc -Wl,--exclude-libs,ALL)
    elseif(APPLE)
        target_link_options(n3k0_clap PRIVATE -Wl,-exported_symbol,_clap_entry)
    elseif(UNIX)
        target_link_options(n3k0_clap PRIVATE -Wl,--exclude-libs,ALL)
    endif()
endif()

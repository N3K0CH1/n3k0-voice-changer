cmake_minimum_required(VERSION 3.22.1)
project(n3k0_bridge LANGUAGES C)

if(NOT DEFINED N3K0_REPO_ROOT)
    get_filename_component(N3K0_REPO_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../../../../.." ABSOLUTE)
endif()

set(N3K0_SRC_DIR "${N3K0_REPO_ROOT}/src")

# Read single-source-of-truth C11 source manifest (`scripts/c_sources.env`)
set(N3K0_SOURCES_ENV "${N3K0_REPO_ROOT}/scripts/c_sources.env")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${N3K0_SOURCES_ENV}")
file(STRINGS "${N3K0_SOURCES_ENV}" _env_lines)
set(N3K0_BRIDGE_CORE_SRCS "")
foreach(_line IN LISTS _env_lines)
    if(_line MATCHES "^(N3K0_DSP_CORE_SRCS|N3K0_NEURAL_SRCS|N3K0_SESSION_SRCS|N3K0_API_SRCS)=\"([^\"]+)\"")
        separate_arguments(_rel_list UNIX_COMMAND "${CMAKE_MATCH_2}")
        foreach(_rel IN LISTS _rel_list)
            list(APPEND N3K0_BRIDGE_CORE_SRCS "${N3K0_REPO_ROOT}/${_rel}")
        endforeach()
    endif()
endforeach()
if(NOT N3K0_BRIDGE_CORE_SRCS)
    message(FATAL_ERROR "Failed to parse C11 sources from ${N3K0_SOURCES_ENV}")
endif()

# Pure-C11 DSP + Android bridge JNI + ashmem seqlock telemetry writer (~300 KB, zero Rust/UI)
add_library(n3k0_bridge SHARED
    "${N3K0_SRC_DIR}/n3k0_android_bridge_jni.c"
    "${N3K0_SRC_DIR}/n3k0_android_audio.c"
    ${N3K0_BRIDGE_CORE_SRCS}
)

target_include_directories(n3k0_bridge PRIVATE
    "${N3K0_SRC_DIR}"
)

target_include_directories(n3k0_bridge SYSTEM PRIVATE
    "${N3K0_REPO_ROOT}/third_party"
)

target_compile_definitions(n3k0_bridge PRIVATE
    N3K0_ENGINE_AS_LIB=1
    _GNU_SOURCE=1
)

target_compile_options(n3k0_bridge PRIVATE
    -std=c11
    -O3
    -fno-math-errno
    -Wall
    -Wextra
    -Werror
    -Wno-unused-parameter
    -Wno-unused-function
    -fvisibility=hidden
)

# Android 15/16 16 KB ELF page alignment (Samsung Galaxy S25 Ultra compatible)
target_link_options(n3k0_bridge PRIVATE
    "-Wl,-z,max-page-size=16384"
    "-Wl,-z,common-page-size=16384"
)

target_link_libraries(n3k0_bridge PRIVATE
    aaudio
    android
    log
    m
    dl
)

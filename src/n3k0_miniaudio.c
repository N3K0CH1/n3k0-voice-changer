/* ------------------------------------------------------------------ */
/* N3K0 Windows Miniaudio Single Compilation Unit                     */
/* Compiles the 97k-LOC miniaudio implementation ONCE per target so   */
/* DSP/session/API edits never trigger miniaudio recompilation.       */
/* ------------------------------------------------------------------ */
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#define MINIAUDIO_IMPLEMENTATION
#define MA_NO_ENCODING
#define MA_NO_DECODING
#define MA_NO_GENERATION
#define MA_NO_NODE_GRAPH
#define MA_NO_RESOURCE_MANAGER
#define MA_NO_ENGINE
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wunused-parameter"
#include "miniaudio.h"
#pragma GCC diagnostic pop
#else
typedef int n3k0_miniaudio_non_windows_stub;
#endif

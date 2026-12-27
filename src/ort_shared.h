/* ------------------------------------------------------------------ */
/* Shared Dynamic ONNX Runtime Loader + GPU Execution Provider Helper  */
/* Used by both FlashSR Neural Polish (neural_polish.h) and RVC v2     */
/* Persona Mode (src/rvc_engine.h). Zero hard link dependency; probes  */
/* DirectML (Windows AMD/NVIDIA/Intel), CUDA, ROCm, and MIGraphX       */
/* dynamically via GetAvailableProviders and falls back cleanly to CPU.*/
/* ------------------------------------------------------------------ */
#ifndef N3K0_ORT_SHARED_H
#define N3K0_ORT_SHARED_H

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <wchar.h>
#include <windows.h>
#else
#include <dlfcn.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#endif
#include <pthread.h>

#include <ort/onnxruntime_c_api.h>
#include "n3k0_log.h"

enum {
    N3K0_EP_AUTO = 0,
    N3K0_EP_CPU = 1,
    N3K0_EP_GPU = 2,
};

enum {
    N3K0_EP_ACTIVE_CPU = 0,
    N3K0_EP_ACTIVE_DML = 1,
    N3K0_EP_ACTIVE_CUDA = 2,
    N3K0_EP_ACTIVE_ROCM = 3,
    N3K0_EP_ACTIVE_MIGRAPHX = 4,
    N3K0_EP_ACTIVE_WEBGPU = 5,
    N3K0_EP_ACTIVE_COREML = 6,
    N3K0_EP_ACTIVE_OPENVINO = 7,
    N3K0_EP_ACTIVE_QNN = 8,
    N3K0_EP_ACTIVE_NNAPI = 9,
};

typedef const OrtApiBase *(ORT_API_CALL *n3k0_fn_OrtGetApiBase)(void);
typedef OrtStatus *(ORT_API_CALL *n3k0_fn_AppendDML)(OrtSessionOptions *options, int device_id);
#ifdef __ANDROID__
typedef OrtStatus *(ORT_API_CALL *n3k0_fn_AppendNnapi)(OrtSessionOptions *options, uint32_t nnapi_flags);
#endif

static pthread_mutex_t g_n3k0_ort_lock = PTHREAD_MUTEX_INITIALIZER;
static void *g_n3k0_ort_lib = NULL;
static const OrtApi *g_n3k0_ort_api = NULL;
static OrtEnv *g_n3k0_ort_env = NULL;
static OrtMemoryInfo *g_n3k0_ort_mem = NULL;
static int g_n3k0_ort_refs = 0;
static char g_n3k0_ort_lib_hint[2048] = "";
static char g_n3k0_asset_dir[2048] = "";

#define N3K0_MAX_ASSET_OVERRIDES 8
typedef struct {
    char rel[256];
    char target[2048];
} N3k0AssetOverride;
static N3k0AssetOverride g_n3k0_asset_overrides[N3K0_MAX_ASSET_OVERRIDES];
static int g_n3k0_asset_override_count = 0;

static void n3k0_ort_set_lib_hint_impl(const char *path) {
    pthread_mutex_lock(&g_n3k0_ort_lock);
    if (path && path[0]) snprintf(g_n3k0_ort_lib_hint, sizeof(g_n3k0_ort_lib_hint), "%s", path);
    else g_n3k0_ort_lib_hint[0] = '\0';
    pthread_mutex_unlock(&g_n3k0_ort_lock);
}

static void n3k0_ort_set_asset_dir_impl(const char *dir) {
    pthread_mutex_lock(&g_n3k0_ort_lock);
    if (dir && dir[0]) snprintf(g_n3k0_asset_dir, sizeof(g_n3k0_asset_dir), "%s", dir);
    else g_n3k0_asset_dir[0] = '\0';
    pthread_mutex_unlock(&g_n3k0_ort_lock);
}

static void n3k0_ort_set_asset_override_impl(const char *rel_path, const char *target_path) {
    if (!rel_path || !rel_path[0]) return;
    pthread_mutex_lock(&g_n3k0_ort_lock);
    int idx = -1;
    for (int i = 0; i < g_n3k0_asset_override_count; i++) {
        if (!strcmp(g_n3k0_asset_overrides[i].rel, rel_path)) {
            idx = i;
            break;
        }
    }
    if (!target_path || !target_path[0]) {
        if (idx >= 0) {
            g_n3k0_asset_override_count--;
            if (idx < g_n3k0_asset_override_count) {
                g_n3k0_asset_overrides[idx] = g_n3k0_asset_overrides[g_n3k0_asset_override_count];
            }
        }
        pthread_mutex_unlock(&g_n3k0_ort_lock);
        return;
    }
    if (idx < 0) {
        if (g_n3k0_asset_override_count >= N3K0_MAX_ASSET_OVERRIDES) {
            pthread_mutex_unlock(&g_n3k0_ort_lock);
            return;
        }
        idx = g_n3k0_asset_override_count++;
    }
    snprintf(g_n3k0_asset_overrides[idx].rel, sizeof(g_n3k0_asset_overrides[idx].rel), "%s", rel_path);
    snprintf(g_n3k0_asset_overrides[idx].target, sizeof(g_n3k0_asset_overrides[idx].target), "%s", target_path);
    pthread_mutex_unlock(&g_n3k0_ort_lock);
}

static const char *n3k0_ort_ep_name(int ep_active) {
    switch (ep_active) {
    case N3K0_EP_ACTIVE_DML:      return "dml";
    case N3K0_EP_ACTIVE_CUDA:     return "cuda";
    case N3K0_EP_ACTIVE_ROCM:     return "rocm";
    case N3K0_EP_ACTIVE_MIGRAPHX: return "migraphx";
    case N3K0_EP_ACTIVE_WEBGPU:   return "webgpu";
    case N3K0_EP_ACTIVE_COREML:   return "coreml";
    case N3K0_EP_ACTIVE_OPENVINO: return "openvino";
    case N3K0_EP_ACTIVE_QNN:      return "qnn";
    case N3K0_EP_ACTIVE_NNAPI:    return "nnapi";
    default:                      return "cpu";
    }
}

#ifdef _WIN32
static void n3k0_exe_dir_w(wchar_t *out, size_t cap) {
    if (!out || cap == 0) return;
    out[0] = L'\0';
    DWORD n = GetModuleFileNameW(NULL, out, (DWORD)cap);
    if (n > 0 && n < cap) {
        out[n] = L'\0';
        wchar_t *sl = wcsrchr(out, L'\\');
        if (!sl) sl = wcsrchr(out, L'/');
        if (sl) *sl = L'\0';
        else out[0] = L'\0';
    } else {
        out[0] = L'\0';
    }
}

static void *n3k0_load_dll_w(const wchar_t *path) {
    if (!path || !path[0]) return NULL;
    HMODULE h = NULL;
    if (wcschr(path, L'\\') || wcschr(path, L'/')) {
        wchar_t full[2048];
        DWORD n = GetFullPathNameW(path, 2048, full, NULL);
        if (n > 0 && n < 2048) {
#ifdef LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
            h = LoadLibraryExW(full, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
#endif
            if (!h) h = LoadLibraryExW(full, NULL, LOAD_WITH_ALTERED_SEARCH_PATH);
        }
    } else {
#ifdef LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
        h = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
#else
        h = LoadLibraryW(path);
#endif
    }
    return (void *)h;
}

static int n3k0_utf8_to_wide(const char *u8, wchar_t *out, size_t cap) {
    if (!u8 || !u8[0] || cap == 0) return 0;
    int n = MultiByteToWideChar(CP_UTF8, 0, u8, -1, out, (int)cap);
    if (n <= 0) {
        out[0] = L'\0';
        return 0;
    }
    return 1;
}

static int n3k0_file_exists_utf8(const char *path) {
    wchar_t wpath[2048];
    if (!n3k0_utf8_to_wide(path, wpath, 2048)) return 0;
    FILE *fp = _wfopen(wpath, L"rb");
    if (!fp) return 0;
    fclose(fp);
    return 1;
}
#else
static void n3k0_exe_dir(char *out, size_t cap) {
    if (!out || cap == 0) return;
    out[0] = '\0';
    ssize_t n = readlink("/proc/self/exe", out, cap - 1);
    if (n > 0 && n < (ssize_t)(cap - 1)) {
        out[n] = '\0';
        char *sl = strrchr(out, '/');
        if (sl) *sl = '\0';
        else out[0] = '\0';
    } else {
        out[0] = '\0';
    }
}

#ifdef __ANDROID__
static int n3k0_is_fd_uri(const char *path) {
    return (path && strncmp(path, "fd://", 5) == 0) ? 1 : 0;
}

static int n3k0_parse_fd_uri(const char *path) {
    if (!n3k0_is_fd_uri(path)) return -1;
    const char *p = path + 5;
    if (*p < '0' || *p > '9') return -1;
    char *end = NULL;
    long v = strtol(p, &end, 10);
    if (!end || *end != '\0' || v < 3 || v > 65535) return -1;
    return (int)v;
}
#endif

static int n3k0_file_exists_utf8(const char *path) {
    if (!path || !path[0]) return 0;
#ifdef __ANDROID__
    if (n3k0_is_fd_uri(path)) {
        int fd = n3k0_parse_fd_uri(path);
        if (fd < 3) return 0;
        struct stat st;
        if (fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0) return 1;
        return 0;
    }
#endif
    FILE *fp = fopen(path, "rb");
    if (!fp) return 0;
    fclose(fp);
    return 1;
}
#endif

/* Safe read-only FILE* opener supporting UTF-8 Windows paths and Android fd:// descriptors. */
static FILE *n3k0_ort_fopen_ro(const char *path) {
    if (!path || !path[0]) return NULL;
#ifdef _WIN32
    wchar_t wpath[2048];
    if (!n3k0_utf8_to_wide(path, wpath, 2048)) return NULL;
    return _wfopen(wpath, L"rb");
#else
#ifdef __ANDROID__
    if (n3k0_is_fd_uri(path)) {
        int fd = n3k0_parse_fd_uri(path);
        if (fd < 3) return NULL;
        struct stat st;
        if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode)) return NULL;
        int dup_fd = fcntl(fd, F_DUPFD_CLOEXEC, 3);
        if (dup_fd < 3) {
            if (dup_fd >= 0) close(dup_fd);
            return NULL;
        }
        FILE *fp = fdopen(dup_fd, "rb");
        if (!fp) {
            close(dup_fd);
            return NULL;
        }
        (void)fseeko(fp, 0, SEEK_SET);
        return fp;
    }
#endif
    return fopen(path, "rb");
#endif
}

/* Locate a bundled asset (e.g. "assets/models/swiftf0.onnx") via overrides, asset dir, exe dir, or CWD. */
static int n3k0_find_asset(const char *rel_path, char *out, size_t cap) {
    if (!rel_path || !rel_path[0] || !out || cap == 0) return -1;
    out[0] = '\0';

    const char *sub_rel = (strncmp(rel_path, "assets/", 7) == 0) ? (rel_path + 7) : NULL;
    char ov_buf[2048] = {0};
    char adir_buf[2048] = {0};
    pthread_mutex_lock(&g_n3k0_ort_lock);
    for (int i = 0; i < g_n3k0_asset_override_count; i++) {
        if (!strcmp(g_n3k0_asset_overrides[i].rel, rel_path) ||
            (sub_rel && !strcmp(g_n3k0_asset_overrides[i].rel, sub_rel))) {
            snprintf(ov_buf, sizeof(ov_buf), "%s", g_n3k0_asset_overrides[i].target);
            break;
        }
    }
    if (g_n3k0_asset_dir[0]) {
        snprintf(adir_buf, sizeof(adir_buf), "%s", g_n3k0_asset_dir);
    }
    pthread_mutex_unlock(&g_n3k0_ort_lock);

    if (ov_buf[0] && n3k0_file_exists_utf8(ov_buf)) {
        snprintf(out, cap, "%s", ov_buf);
        return 0;
    }
    if (adir_buf[0]) {
        snprintf(out, cap, "%s/%s", adir_buf, rel_path);
        if (n3k0_file_exists_utf8(out)) return 0;
        if (sub_rel) {
            snprintf(out, cap, "%s/%s", adir_buf, sub_rel);
            if (n3k0_file_exists_utf8(out)) return 0;
        }
    }
    {
#ifdef _WIN32
        char env_dir_buf[2048] = {0};
        const wchar_t *wenv = _wgetenv(L"N3K0_ASSET_DIR");
        const char *env_dir = NULL;
        if (wenv && wenv[0] &&
            WideCharToMultiByte(CP_UTF8, 0, wenv, -1, env_dir_buf, (int)sizeof(env_dir_buf), NULL, NULL) > 0) {
            env_dir = env_dir_buf;
        }
#else
        const char *env_dir = getenv("N3K0_ASSET_DIR");
#endif
        if (env_dir && env_dir[0]) {
            snprintf(out, cap, "%s/%s", env_dir, rel_path);
            if (n3k0_file_exists_utf8(out)) return 0;
            if (sub_rel) {
                snprintf(out, cap, "%s/%s", env_dir, sub_rel);
                if (n3k0_file_exists_utf8(out)) return 0;
            }
        }
    }
    out[0] = '\0';
#ifdef _WIN32
    wchar_t wdir[1024];
    n3k0_exe_dir_w(wdir, 1024);
    char dir[3072];
    dir[0] = '\0';
    if (wdir[0] && WideCharToMultiByte(CP_UTF8, 0, wdir, -1, dir, (int)sizeof(dir), NULL, NULL) <= 0) {
        dir[0] = '\0';
    }
    const char *prefixes[4] = {dir, "", NULL, NULL};
    char internal_dir[3120];
    if (dir[0]) {
        snprintf(internal_dir, sizeof(internal_dir), "%s/_internal", dir);
        prefixes[1] = internal_dir;
        prefixes[2] = ".";
    } else {
        prefixes[0] = ".";
        prefixes[1] = NULL;
    }
    for (int i = 0; i < 4 && prefixes[i]; i++) {
        if (prefixes[i][0] == '.' && prefixes[i][1] == '\0')
            snprintf(out, cap, "%s", rel_path);
        else
            snprintf(out, cap, "%s/%s", prefixes[i], rel_path);
        if (n3k0_file_exists_utf8(out)) return 0;
    }
#else
    char dir[1024];
    n3k0_exe_dir(dir, sizeof(dir));
    if (dir[0]) {
        snprintf(out, cap, "%s/%s", dir, rel_path);
        if (n3k0_file_exists_utf8(out)) return 0;
        snprintf(out, cap, "%s/_internal/%s", dir, rel_path);
        if (n3k0_file_exists_utf8(out)) return 0;
        snprintf(out, cap, "%s/../share/n3k0-voice-changer/%s", dir, rel_path);
        if (n3k0_file_exists_utf8(out)) return 0;
    }
    snprintf(out, cap, "%s", rel_path);
    if (n3k0_file_exists_utf8(out)) return 0;
#endif
    out[0] = '\0';
    return -1;
}

static OrtStatus *n3k0_ort_create_session_utf8(const OrtApi *api, const OrtEnv *env, const char *utf8_path,
                                               const OrtSessionOptions *opts, OrtSession **out) {
    if (!utf8_path || !utf8_path[0]) {
        return api->CreateStatus(ORT_INVALID_ARGUMENT, "empty model path");
    }
#ifdef _WIN32
    wchar_t wpath[2048];
    if (!n3k0_utf8_to_wide(utf8_path, wpath, 2048)) {
        return api->CreateStatus(ORT_INVALID_ARGUMENT, "invalid UTF-8 model path");
    }
    return api->CreateSession(env, wpath, opts, out);
#else
#ifdef __ANDROID__
    if (n3k0_is_fd_uri(utf8_path)) {
        int fd = n3k0_parse_fd_uri(utf8_path);
        if (fd < 3) {
            return api->CreateStatus(ORT_INVALID_ARGUMENT, "invalid fd:// model URI");
        }
        struct stat st;
        if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size <= 0 ||
            (uint64_t)st.st_size > (512ULL * 1024ULL * 1024ULL)) {
            return api->CreateStatus(ORT_INVALID_ARGUMENT, "invalid fd:// model descriptor or size");
        }
        size_t sz = (size_t)st.st_size;
        void *mapped = mmap(NULL, sz, PROT_READ, MAP_PRIVATE, fd, 0);
        if (mapped == MAP_FAILED) {
            return api->CreateStatus(ORT_RUNTIME_EXCEPTION, "mmap failed on fd:// model");
        }
        OrtStatus *s = api->CreateSessionFromArray(env, mapped, sz, opts, out);
        munmap(mapped, sz);
        return s;
    }
#endif
    return api->CreateSession(env, utf8_path, opts, out);
#endif
}

static int n3k0_ort_acquire(const OrtApi **api_out, OrtEnv **env_out, OrtMemoryInfo **mem_out, void **lib_out) {
    pthread_mutex_lock(&g_n3k0_ort_lock);
    if (g_n3k0_ort_api && g_n3k0_ort_env && g_n3k0_ort_mem) {
        g_n3k0_ort_refs++;
        if (api_out) *api_out = g_n3k0_ort_api;
        if (env_out) *env_out = g_n3k0_ort_env;
        if (mem_out) *mem_out = g_n3k0_ort_mem;
        if (lib_out) *lib_out = g_n3k0_ort_lib;
        pthread_mutex_unlock(&g_n3k0_ort_lock);
        return 1;
    }

    void *lib = NULL;
    OrtStatus *st = NULL;
    const OrtApi *api = NULL;
    OrtEnv *env = NULL;
    OrtMemoryInfo *mem = NULL;
    char warn_msg[384] = {0};

#ifdef _WIN32
    const wchar_t *env_lib = _wgetenv(L"N3K0_ORT_LIB");
    if (env_lib && env_lib[0]) lib = n3k0_load_dll_w(env_lib);
    if (!lib && g_n3k0_ort_lib_hint[0]) {
        wchar_t whint[2048];
        if (n3k0_utf8_to_wide(g_n3k0_ort_lib_hint, whint, 2048)) lib = n3k0_load_dll_w(whint);
    }
    wchar_t dir[1024];
    n3k0_exe_dir_w(dir, 1024);
    const wchar_t *lib_cands[] = {
        L"onnxruntime.dll",
        L"_internal\\onnxruntime.dll",
        L"ort\\onnxruntime.dll",
        L"_internal\\ort\\onnxruntime.dll",
    };
    for (int i = 0; i < 4 && !lib; i++) {
        wchar_t cand[1280];
        if (dir[0]) {
            swprintf(cand, 1280, L"%ls\\%ls", dir, lib_cands[i]);
            lib = n3k0_load_dll_w(cand);
        }
    }
    if (!lib) lib = n3k0_load_dll_w(L"onnxruntime.dll");
    if (!lib) {
        snprintf(warn_msg, sizeof(warn_msg),
                 "ONNX Runtime unavailable: failed to load onnxruntime.dll (err=%lu)",
                 (unsigned long)GetLastError());
        goto fail;
    }
    n3k0_fn_OrtGetApiBase get_base =
        (n3k0_fn_OrtGetApiBase)(void *)GetProcAddress((HMODULE)lib, "OrtGetApiBase");
#else
    const char *env_lib = getenv("N3K0_ORT_LIB");
    if (env_lib && env_lib[0]) lib = dlopen(env_lib, RTLD_NOW | RTLD_LOCAL);
    if (!lib && g_n3k0_ort_lib_hint[0]) lib = dlopen(g_n3k0_ort_lib_hint, RTLD_NOW | RTLD_LOCAL);
    char dir[1024];
    n3k0_exe_dir(dir, sizeof(dir));
    const char *lib_cands[] = {
        "ort/libonnxruntime.so.1",
        "libonnxruntime.so.1",
        "_internal/libonnxruntime.so.1",
        "_internal/ort/libonnxruntime.so.1",
        "../share/n3k0-voice-changer/ort/libonnxruntime.so.1",
        "ort/libonnxruntime.so",
        "libonnxruntime.so",
        "_internal/libonnxruntime.so",
        "../share/n3k0-voice-changer/ort/libonnxruntime.so",
    };
    for (int i = 0; i < (int)(sizeof(lib_cands) / sizeof(lib_cands[0])) && !lib; i++) {
        char cand[1280];
        if (dir[0]) {
            snprintf(cand, sizeof(cand), "%s/%s", dir, lib_cands[i]);
            lib = dlopen(cand, RTLD_NOW | RTLD_LOCAL);
        }
    }
    if (!lib) lib = dlopen("libonnxruntime.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!lib) lib = dlopen("libonnxruntime.so", RTLD_NOW | RTLD_LOCAL);
    if (!lib) {
        const char *de = dlerror();
        snprintf(warn_msg, sizeof(warn_msg),
                 "ONNX Runtime unavailable: failed to load libonnxruntime.so (%s)",
                 de ? de : "not found");
        goto fail;
    }
    n3k0_fn_OrtGetApiBase get_base = (n3k0_fn_OrtGetApiBase)dlsym(lib, "OrtGetApiBase");
#endif
    if (!get_base) {
        snprintf(warn_msg, sizeof(warn_msg), "ONNX Runtime unavailable: OrtGetApiBase missing");
        goto fail;
    }
    const OrtApiBase *base = get_base();
    api = base ? base->GetApi(20) : NULL;
    if (!api) {
        snprintf(warn_msg, sizeof(warn_msg), "ONNX Runtime unavailable: incompatible API version (need >= 20)");
        goto fail;
    }
    st = api->CreateEnv(ORT_LOGGING_LEVEL_ERROR, "n3k0_ort", &env);
    if (st) goto fail;
    st = api->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &mem);
    if (st) goto fail;

    g_n3k0_ort_lib = lib;
    g_n3k0_ort_api = api;
    g_n3k0_ort_env = env;
    g_n3k0_ort_mem = mem;
    g_n3k0_ort_refs = 1;
    if (api_out) *api_out = api;
    if (env_out) *env_out = env;
    if (mem_out) *mem_out = mem;
    if (lib_out) *lib_out = lib;
    pthread_mutex_unlock(&g_n3k0_ort_lock);
    return 1;

fail:
    if (st && api) {
        snprintf(warn_msg, sizeof(warn_msg), "ONNX Runtime init failed: %s", api->GetErrorMessage(st));
        api->ReleaseStatus(st);
    }
    if (api) {
        if (mem) api->ReleaseMemoryInfo(mem);
        if (env) api->ReleaseEnv(env);
    }
#ifdef _WIN32
    if (lib) FreeLibrary((HMODULE)lib);
#else
    if (lib) dlclose(lib);
#endif
    pthread_mutex_unlock(&g_n3k0_ort_lock);
    if (warn_msg[0]) n3k0_logf(N3K0_LOG_WARN, "%s", warn_msg);
    return 0;
}

static void n3k0_ort_release(void) {
    pthread_mutex_lock(&g_n3k0_ort_lock);
    if (g_n3k0_ort_refs > 0) g_n3k0_ort_refs--;
    /* Keep ORT shared library & OrtEnv pinned for process lifetime once loaded:
     * mid-process dlclose/FreeLibrary + reload of ONNX Runtime can corrupt C++ static registries. */
    pthread_mutex_unlock(&g_n3k0_ort_lock);
}

static int n3k0_ort_has_provider(const OrtApi *api, const char *name) {
    if (!api || !api->GetAvailableProviders || !api->ReleaseAvailableProviders) return 0;
    char **provs = NULL;
    int n = 0;
    OrtStatus *st = api->GetAvailableProviders(&provs, &n);
    if (st) {
        api->ReleaseStatus(st);
        return 0;
    }
    int found = 0;
    for (int i = 0; i < n; i++) {
        if (provs[i] && strcmp(provs[i], name) == 0) {
            found = 1;
            break;
        }
    }
    OrtStatus *rst = api->ReleaseAvailableProviders(provs, n);
    if (rst) api->ReleaseStatus(rst);
    return found;
}

static int n3k0_ort_check_tensor(const OrtApi *api, const OrtValue *v,
                                 ONNXTensorElementDataType expect_type,
                                 size_t min_elems, size_t *out_elems) {
    if (out_elems) *out_elems = 0;
    if (!api || !v) return 0;
    OrtTensorTypeAndShapeInfo *info = NULL;
    OrtStatus *st = api->GetTensorTypeAndShape(v, &info);
    if (st || !info) {
        if (st) api->ReleaseStatus(st);
        return 0;
    }
    ONNXTensorElementDataType et = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
    size_t cnt = 0;
    OrtStatus *s1 = api->GetTensorElementType(info, &et);
    OrtStatus *s2 = !s1 ? api->GetTensorShapeElementCount(info, &cnt) : NULL;
    api->ReleaseTensorTypeAndShapeInfo(info);
    if (s1) api->ReleaseStatus(s1);
    if (s2) api->ReleaseStatus(s2);
    if (s1 || s2 || et != expect_type || cnt < min_elems) return 0;
    if (out_elems) *out_elems = cnt;
    return 1;
}

/* Configure session options + optional GPU EP probing. Returns N3K0_EP_ACTIVE_*. */
static int n3k0_ort_configure_options(const OrtApi *api, void *lib, OrtSessionOptions *opts, int ep_pref,
                                      int cpu_threads) {
    if (cpu_threads < 1) cpu_threads = 1;
    if (cpu_threads > 8) cpu_threads = 8;
    OrtStatus *st = api->SetIntraOpNumThreads(opts, cpu_threads);
    if (st) api->ReleaseStatus(st);
    st = api->SetInterOpNumThreads(opts, 1);
    if (st) api->ReleaseStatus(st);
    st = api->SetSessionGraphOptimizationLevel(opts, ORT_ENABLE_ALL);
    if (st) api->ReleaseStatus(st);
    if (api->AddSessionConfigEntry) {
        /* Enable spinning on multi-thread neural graphs to eliminate per-op OS futex stalls
         * (-10 to -120 ms/chunk on CPU!), while keeping 1-thread helper graphs spin-free. */
        st = api->AddSessionConfigEntry(opts, "session.intra_op.allow_spinning", cpu_threads > 1 ? "1" : "0");
        if (st) api->ReleaseStatus(st);
        /* Flush subnormal floats to zero on x86/ARM to avoid 5-10x denormal slowdowns in quiet tails. */
        st = api->AddSessionConfigEntry(opts, "session.set_denormal_as_zero", "1");
        if (st) api->ReleaseStatus(st);
    }

    if (ep_pref == N3K0_EP_CPU) return N3K0_EP_ACTIVE_CPU;

    /* 1) CUDA (Windows & Linux NVIDIA) — use HEURISTIC cuDNN search to avoid multi-second stalls */
    if (n3k0_ort_has_provider(api, "CUDAExecutionProvider") && api->SessionOptionsAppendExecutionProvider_CUDA) {
        OrtCUDAProviderOptions co;
        memset(&co, 0, sizeof(co));
        co.device_id = 0;
        co.cudnn_conv_algo_search = OrtCudnnConvAlgoSearchHeuristic;
        co.gpu_mem_limit = SIZE_MAX;
        co.do_copy_in_default_stream = 1;
        st = api->SessionOptionsAppendExecutionProvider_CUDA(opts, &co);
        if (!st) return N3K0_EP_ACTIVE_CUDA;
        api->ReleaseStatus(st);
    }

#ifdef _WIN32
    /* 2) DirectML (Windows DX12: AMD Radeon, NVIDIA, Intel Arc/iGPU) */
    if (lib && n3k0_ort_has_provider(api, "DmlExecutionProvider")) {
        n3k0_fn_AppendDML fn_dml =
            (n3k0_fn_AppendDML)(void *)GetProcAddress((HMODULE)lib, "OrtSessionOptionsAppendExecutionProvider_DML");
        if (fn_dml) {
            /* DirectML requires sequential execution and disabled mem pattern */
            st = api->DisableMemPattern(opts);
            if (st) api->ReleaseStatus(st);
            st = api->SetSessionExecutionMode(opts, ORT_SEQUENTIAL);
            if (st) api->ReleaseStatus(st);
            st = fn_dml(opts, 0);
            if (!st) return N3K0_EP_ACTIVE_DML;
            api->ReleaseStatus(st);
            /* Restore mem pattern for CPU fallback */
            if (api->EnableMemPattern) {
                st = api->EnableMemPattern(opts);
                if (st) api->ReleaseStatus(st);
            }
        }
    }
#else
#ifndef __ANDROID__
    (void)lib;
#endif
    /* 2) WebGPU (cross-vendor Vulkan GPU on Linux/Windows/macOS when plugin EP is present) */
    if (n3k0_ort_has_provider(api, "WebGpuExecutionProvider") &&
        api->SessionOptionsAppendExecutionProvider) {
        st = api->SessionOptionsAppendExecutionProvider(opts, "WebGPU", NULL, NULL, 0);
        if (!st) return N3K0_EP_ACTIVE_WEBGPU;
        api->ReleaseStatus(st);
    }
    /* 3) MIGraphX / ROCm (Linux AMD GPUs when user installs GPU ORT; ABI-safe string key-value API) */
    if (n3k0_ort_has_provider(api, "MIGraphXExecutionProvider") &&
        api->SessionOptionsAppendExecutionProvider) {
        const char *mkeys[1] = {"device_id"};
        const char *mvals[1] = {"0"};
        st = api->SessionOptionsAppendExecutionProvider(opts, "MIGraphX", mkeys, mvals, 1);
        if (!st) return N3K0_EP_ACTIVE_MIGRAPHX;
        api->ReleaseStatus(st);
    }
    if (n3k0_ort_has_provider(api, "ROCMExecutionProvider") && api->SessionOptionsAppendExecutionProvider_ROCM) {
        OrtROCMProviderOptions ro;
        memset(&ro, 0, sizeof(ro));
        ro.device_id = 0;
        ro.gpu_mem_limit = SIZE_MAX;
        ro.do_copy_in_default_stream = 1;
        st = api->SessionOptionsAppendExecutionProvider_ROCM(opts, &ro);
        if (!st) return N3K0_EP_ACTIVE_ROCM;
        api->ReleaseStatus(st);
    }
#ifdef __APPLE__
    if (n3k0_ort_has_provider(api, "CoreMLExecutionProvider") &&
        api->SessionOptionsAppendExecutionProvider) {
        st = api->SessionOptionsAppendExecutionProvider(opts, "CoreML", NULL, NULL, 0);
        if (!st) return N3K0_EP_ACTIVE_COREML;
        api->ReleaseStatus(st);
    }
#endif
#ifdef __ANDROID__
    if (ep_pref == N3K0_EP_GPU) {
        if (api->SessionOptionsAppendExecutionProvider &&
            n3k0_ort_has_provider(api, "QNNExecutionProvider")) {
            const char *qkeys[1] = {"backend_path"};
            const char *qvals[1] = {"libQnnHtp.so"};
            st = api->SessionOptionsAppendExecutionProvider(opts, "QNN", qkeys, qvals, 1);
            if (!st) return N3K0_EP_ACTIVE_QNN;
            api->ReleaseStatus(st);
        }
        if (lib && n3k0_ort_has_provider(api, "NnapiExecutionProvider")) {
            n3k0_fn_AppendNnapi fn_nnapi =
                (n3k0_fn_AppendNnapi)dlsym(lib, "OrtSessionOptionsAppendExecutionProvider_Nnapi");
            if (fn_nnapi) {
                st = fn_nnapi(opts, 0u);
                if (!st) return N3K0_EP_ACTIVE_NNAPI;
                api->ReleaseStatus(st);
            }
        }
    }
#endif
    if (n3k0_ort_has_provider(api, "OpenVINOExecutionProvider") &&
        api->SessionOptionsAppendExecutionProvider) {
        st = api->SessionOptionsAppendExecutionProvider(opts, "OpenVINO", NULL, NULL, 0);
        if (!st) return N3K0_EP_ACTIVE_OPENVINO;
        api->ReleaseStatus(st);
    }
#endif

    return N3K0_EP_ACTIVE_CPU;
}

#endif /* N3K0_ORT_SHARED_H */

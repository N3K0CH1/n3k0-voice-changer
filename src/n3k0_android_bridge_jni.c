/* ------------------------------------------------------------------ */
/* N3K0 Android UID 2000 Bridge Pure-C11 JNI & Ashmem Telemetry Layer */
/* Compiled into `libn3k0_bridge.so` (ZERO Slint / OpenGL overhead)   */
/* so the privileged N3k0AudioBridgeService runs our full C11 engine  */
/* in <15 MB RAM with wait-free DirectByteBuffer PCM and ashmem       */
/* seqlock telemetry readable at 30 Hz from the Rust/Slint UI.        */
/* ------------------------------------------------------------------ */
#ifdef __ANDROID__

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include <android/log.h>
#include <android/sharedmem.h>
#include <fcntl.h>
#include <jni.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#include "n3k0_engine_api.h"
#include "n3k0_android_audio.h"

#define BRIDGE_LOG_TAG "N3K0BridgeJNI"
#define N3K0_BRIDGE_SHM_MAGIC 0x4E334B30u /* "N3K0" */
#define N3K0_BRIDGE_SHM_ABI_VER 1u
#define N3K0_BRIDGE_SHM_BYTES 4096u
#define N3K0_BRIDGE_TEL_WORDS ((sizeof(N3k0FullTelemetry) + 3u) / 4u)

/* Must match `BridgeShmPage` in rust/src/engine_transport.rs bit-for-bit! */
typedef struct {
    uint32_t magic;
    uint32_t abi_ver;
    uint32_t tel_size;
    uint32_t alive;           /* atomic: 1 = running, 0 = stopped */
    uint32_t capture_sr;      /* atomic: live input sample rate (e.g. 16000 SCO or 48000) */
    uint32_t capture_silenced;/* atomic: 1 if OS silenced physical mic capture */
    uint32_t last_event_kind; /* atomic: N3K0_EV_* */
    uint32_t event_seq;       /* atomic seqlock: odd = writing, even = coherent */
    uint64_t tel_seq;         /* atomic seqlock: odd = writing, even = coherent */
    uint32_t tel_words[N3K0_BRIDGE_TEL_WORDS];
    unsigned char last_event_msg[256];
} N3k0BridgeShm;

_Static_assert(sizeof(N3k0BridgeShm) <= N3K0_BRIDGE_SHM_BYTES,
               "N3k0BridgeShm must fit inside a single 4096-byte ashmem page");

static pthread_mutex_t g_jni_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_rwlock_t g_host_rwlock = PTHREAD_RWLOCK_INITIALIZER;
static pthread_mutex_t g_ev_lock = PTHREAD_MUTEX_INITIALIZER;
static N3k0Host *g_host = NULL;
static N3k0BridgeShm *g_shm = NULL;
static pthread_t g_tel_th;
static int g_tel_run = 0; /* atomic */
static int g_tel_started = 0;

static void bridge_shm_write_event_locked(N3k0BridgeShm *shm, uint32_t kind, const char *msg) {
    char tmp[256];
    if (msg) {
        snprintf(tmp, sizeof(tmp), "%s", msg);
    } else {
        tmp[0] = '\0';
    }
    uint32_t s = __atomic_load_n(&shm->event_seq, __ATOMIC_RELAXED);
    if (s & 1u) s += 1u;
    __atomic_store_n(&shm->event_seq, s + 1u, __ATOMIC_RELEASE);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    __atomic_store_n(&shm->last_event_kind, kind, __ATOMIC_RELAXED);
    for (size_t i = 0; i < sizeof(shm->last_event_msg); i++) {
        __atomic_store_n(&shm->last_event_msg[i], (unsigned char)tmp[i], __ATOMIC_RELAXED);
        if (tmp[i] == '\0') break;
    }
    __atomic_store_n(&shm->event_seq, s + 2u, __ATOMIC_RELEASE);
}

static void bridge_event_cb(int kind, const char *msg, void *user) {
    (void)user;
    __android_log_print(kind == N3K0_EV_ERROR ? ANDROID_LOG_ERROR : ANDROID_LOG_INFO,
                        BRIDGE_LOG_TAG, "engine event kind=%d: %s", kind, msg ? msg : "");
    pthread_mutex_lock(&g_ev_lock);
    N3k0BridgeShm *shm = __atomic_load_n(&g_shm, __ATOMIC_ACQUIRE);
    if (shm) {
        bridge_shm_write_event_locked(shm, (uint32_t)kind, msg);
        if (kind == N3K0_EV_EXITED) {
            __atomic_store_n(&shm->alive, 0u, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&g_ev_lock);
}

static void *bridge_tel_pump(void *arg) {
    (void)arg;
    N3k0FullTelemetry tel;
    memset(&tel, 0, sizeof(tel));
    while (__atomic_load_n(&g_tel_run, __ATOMIC_ACQUIRE)) {
        N3k0BridgeShm *shm = __atomic_load_n(&g_shm, __ATOMIC_ACQUIRE);
        if (shm) {
            int alive = 0;
            int got_tel = 0;
            pthread_rwlock_rdlock(&g_host_rwlock);
            N3k0Host *h = g_host;
            if (h) {
                alive = n3k0_host_is_alive(h) ? 1 : 0;
                got_tel = n3k0_host_poll_telemetry(h, &tel);
            }
            pthread_rwlock_unlock(&g_host_rwlock);

            __atomic_store_n(&shm->alive, (uint32_t)alive, __ATOMIC_RELEASE);
            __atomic_store_n(&shm->capture_sr, (uint32_t)n3k0_android_bridge_get_capture_sr(), __ATOMIC_RELAXED);
            __atomic_store_n(&shm->capture_silenced,
                             n3k0_android_bridge_is_capture_silenced() ? 1u : 0u, __ATOMIC_RELEASE);
            if (got_tel) {
                uint32_t tmp_words[N3K0_BRIDGE_TEL_WORDS];
                memset(tmp_words, 0, sizeof(tmp_words));
                memcpy(tmp_words, &tel, sizeof(tel));
                uint64_t s = __atomic_load_n(&shm->tel_seq, __ATOMIC_RELAXED);
                if (s & 1u) s += 1u;
                __atomic_store_n(&shm->tel_seq, s + 1u, __ATOMIC_RELEASE);
                __atomic_thread_fence(__ATOMIC_RELEASE);
                for (size_t i = 0; i < N3K0_BRIDGE_TEL_WORDS; i++) {
                    __atomic_store_n(&shm->tel_words[i], tmp_words[i], __ATOMIC_RELAXED);
                }
                __atomic_store_n(&shm->tel_seq, s + 2u, __ATOMIC_RELEASE);
            }
        }
        usleep(20000); /* 50 Hz shm telemetry mirror (< 0.05% CPU) */
    }
    return NULL;
}

static size_t bridge_query_shm_size(int fd) {
    if (fd < 3) return 0;
    size_t sz = ASharedMemory_getSize(fd);
    if (sz > 0) return sz;
    struct stat st;
    if (fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0) {
        return (size_t)st.st_size;
    }
    return 0;
}

static void bridge_stop_locked(void) {
    __atomic_store_n(&g_tel_run, 0, __ATOMIC_RELEASE);
    if (g_tel_started) {
        pthread_join(g_tel_th, NULL);
        g_tel_started = 0;
    }

    pthread_rwlock_wrlock(&g_host_rwlock);
    N3k0Host *h = g_host;
    __atomic_store_n(&g_host, NULL, __ATOMIC_SEQ_CST);
    pthread_rwlock_unlock(&g_host_rwlock);

    /* Stop host AFTER releasing g_host_rwlock to prevent lock inversion with callbacks/joins */
    if (h) n3k0_host_stop(h);

    pthread_mutex_lock(&g_ev_lock);
    N3k0BridgeShm *shm = g_shm;
    __atomic_store_n(&g_shm, NULL, __ATOMIC_SEQ_CST);
    pthread_mutex_unlock(&g_ev_lock);

    if (shm) {
        __atomic_store_n(&shm->alive, 0u, __ATOMIC_RELEASE);
        munmap(shm, N3K0_BRIDGE_SHM_BYTES);
    }
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeConfigure(
    JNIEnv *env, jclass cls, jstring jOrtLib, jstring jAssetDir) {
    (void)cls;
    if (jOrtLib) {
        const char *p = (*env)->GetStringUTFChars(env, jOrtLib, NULL);
        if (p) {
            n3k0_host_set_ort_lib_hint(p);
            (*env)->ReleaseStringUTFChars(env, jOrtLib, p);
        }
    }
    if (jAssetDir) {
        const char *d = (*env)->GetStringUTFChars(env, jAssetDir, NULL);
        if (d) {
            n3k0_host_set_asset_dir(d);
            (*env)->ReleaseStringUTFChars(env, jAssetDir, d);
        }
    }
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeSetAssetFd(
    JNIEnv *env, jclass cls, jstring jRelPath, jint fd) {
    (void)cls;
    if (!jRelPath) return;
    const char *rel = (*env)->GetStringUTFChars(env, jRelPath, NULL);
    if (!rel) return;
    if (fd >= 3 && fd <= 65535) {
        char uri[32];
        snprintf(uri, sizeof(uri), "fd://%d", (int)fd);
        n3k0_host_set_asset_override(rel, uri);
    } else {
        n3k0_host_set_asset_override(rel, "");
    }
    (*env)->ReleaseStringUTFChars(env, jRelPath, rel);
}

JNIEXPORT jboolean JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeStart(
    JNIEnv *env, jclass cls, jint shmFd, jstring jOutMode,
    jboolean lowLatency, jboolean echoCancel,
    jdouble f0Init, jdouble timbreInit, jdouble h12Init, jdouble confInit,
    jobjectArray jKeys, jdoubleArray jVals) {
    (void)cls;
    pthread_mutex_lock(&g_jni_lock);
    bridge_stop_locked();

    N3k0BridgeShm *mapped_shm = NULL;
    if (shmFd >= 3 && bridge_query_shm_size((int)shmFd) >= N3K0_BRIDGE_SHM_BYTES) {
        void *m = mmap(NULL, N3K0_BRIDGE_SHM_BYTES, PROT_READ | PROT_WRITE, MAP_SHARED, (int)shmFd, 0);
        if (m != MAP_FAILED) {
            N3k0BridgeShm *shm = (N3k0BridgeShm *)m;
            /* Initialize reused ashmem page atomically without memset over live seqlocks */
            __atomic_store_n(&shm->magic, 0u, __ATOMIC_RELEASE);
            __atomic_store_n(&shm->alive, 0u, __ATOMIC_RELEASE);

            uint64_t ts = __atomic_load_n(&shm->tel_seq, __ATOMIC_RELAXED);
            if (ts & 1u) ts += 1u;
            __atomic_store_n(&shm->tel_seq, ts + 1u, __ATOMIC_RELEASE);
            __atomic_thread_fence(__ATOMIC_RELEASE);
            for (size_t i = 0; i < N3K0_BRIDGE_TEL_WORDS; i++) {
                __atomic_store_n(&shm->tel_words[i], 0u, __ATOMIC_RELAXED);
            }
            __atomic_store_n(&shm->tel_seq, ts + 2u, __ATOMIC_RELEASE);

            pthread_mutex_lock(&g_ev_lock);
            bridge_shm_write_event_locked(shm, 0u, "");
            __atomic_store_n(&shm->abi_ver, N3K0_BRIDGE_SHM_ABI_VER, __ATOMIC_RELEASE);
            __atomic_store_n(&shm->tel_size, (uint32_t)sizeof(N3k0FullTelemetry), __ATOMIC_RELEASE);
            __atomic_store_n(&shm->capture_sr, (uint32_t)SAMPLE_RATE, __ATOMIC_RELEASE);
            __atomic_store_n(&shm->capture_silenced, 0u, __ATOMIC_RELEASE);
            /* Publish magic LAST with release semantics so concurrent readers see coherent header */
            __atomic_store_n(&shm->magic, N3K0_BRIDGE_SHM_MAGIC, __ATOMIC_RELEASE);
            __atomic_store_n(&g_shm, shm, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&g_ev_lock);
            mapped_shm = shm;
        }
    }

    const char *out_mode = jOutMode ? (*env)->GetStringUTFChars(env, jOutMode, NULL) : NULL;
    int n_params = 0;
    const char **keys = NULL;
    double *vals = NULL;
    jstring *jkey_objs = NULL;
    if (jKeys && jVals) {
        jsize nk = (*env)->GetArrayLength(env, jKeys);
        jsize nv = (*env)->GetArrayLength(env, jVals);
        n_params = (nk < nv ? (int)nk : (int)nv);
        if (n_params > 64) n_params = 64;
        if (n_params > 0) {
            keys = (const char **)calloc((size_t)n_params, sizeof(const char *));
            vals = (double *)calloc((size_t)n_params, sizeof(double));
            jkey_objs = (jstring *)calloc((size_t)n_params, sizeof(jstring));
            jdouble *jv = (*env)->GetDoubleArrayElements(env, jVals, NULL);
            if (keys && vals && jkey_objs && jv) {
                for (int i = 0; i < n_params; i++) {
                    jkey_objs[i] = (jstring)(*env)->GetObjectArrayElement(env, jKeys, i);
                    keys[i] = jkey_objs[i] ? (*env)->GetStringUTFChars(env, jkey_objs[i], NULL) : NULL;
                    vals[i] = (double)jv[i];
                }
            } else {
                n_params = 0;
            }
            if (jv) (*env)->ReleaseDoubleArrayElements(env, jVals, jv, JNI_ABORT);
        }
    }

    N3k0HostConfig cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.in_dev = "bridge:capture";
    cfg.out_dev = (out_mode && out_mode[0]) ? out_mode : "bridge:injector";
    cfg.mon_dev = "default";
    cfg.low_latency = lowLatency ? 1 : 0;
    cfg.echo_cancel = echoCancel ? 1 : 0;
    cfg.f0_init = (double)f0Init;
    cfg.timbre_init = (double)timbreInit;
    cfg.h12_init = (double)h12Init;
    cfg.conf_init = (double)confInit;
    cfg.param_keys = keys;
    cfg.param_vals = vals;
    cfg.param_count = n_params;

    N3k0Host *h = n3k0_host_start(&cfg, bridge_event_cb, NULL);

    if (out_mode) (*env)->ReleaseStringUTFChars(env, jOutMode, out_mode);
    if (jkey_objs) {
        for (int i = 0; i < n_params; i++) {
            if (jkey_objs[i] && keys && keys[i]) {
                (*env)->ReleaseStringUTFChars(env, jkey_objs[i], keys[i]);
            }
            if (jkey_objs[i]) (*env)->DeleteLocalRef(env, jkey_objs[i]);
        }
        free(jkey_objs);
    }
    free(keys);
    free(vals);

    if (!h) {
        bridge_stop_locked();
        pthread_mutex_unlock(&g_jni_lock);
        return JNI_FALSE;
    }

    pthread_rwlock_wrlock(&g_host_rwlock);
    __atomic_store_n(&g_host, h, __ATOMIC_RELEASE);
    pthread_rwlock_unlock(&g_host_rwlock);

    if (mapped_shm) {
        __atomic_store_n(&mapped_shm->alive, n3k0_host_is_alive(h) ? 1u : 0u, __ATOMIC_RELEASE);
    }
    __atomic_store_n(&g_tel_run, 1, __ATOMIC_RELEASE);
    if (pthread_create(&g_tel_th, NULL, bridge_tel_pump, NULL) == 0) {
        g_tel_started = 1;
    }
    pthread_mutex_unlock(&g_jni_lock);
    return JNI_TRUE;
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeStop(JNIEnv *env, jclass cls) {
    (void)env;
    (void)cls;
    pthread_mutex_lock(&g_jni_lock);
    bridge_stop_locked();
    pthread_mutex_unlock(&g_jni_lock);
}

JNIEXPORT jboolean JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeIsAlive(JNIEnv *env, jclass cls) {
    (void)env;
    (void)cls;
    pthread_rwlock_rdlock(&g_host_rwlock);
    N3k0Host *h = g_host;
    jboolean alive = (h && n3k0_host_is_alive(h)) ? JNI_TRUE : JNI_FALSE;
    pthread_rwlock_unlock(&g_host_rwlock);
    return alive;
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeSetParamId(
    JNIEnv *env, jclass cls, jint paramId, jdouble val) {
    (void)env;
    (void)cls;
    pthread_rwlock_rdlock(&g_host_rwlock);
    N3k0Host *h = g_host;
    if (h) n3k0_host_set_param_id(h, (int)paramId, (double)val);
    pthread_rwlock_unlock(&g_host_rwlock);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeSetParamsBatch(
    JNIEnv *env, jclass cls, jintArray jIds, jdoubleArray jVals) {
    (void)cls;
    if (!jIds || !jVals) return;
    jsize ni = (*env)->GetArrayLength(env, jIds);
    jsize nv = (*env)->GetArrayLength(env, jVals);
    int n = ni < nv ? (int)ni : (int)nv;
    if (n <= 0) return;
    if (n > 64) n = 64;
    jint *ids = (*env)->GetIntArrayElements(env, jIds, NULL);
    jdouble *vals = (*env)->GetDoubleArrayElements(env, jVals, NULL);
    if (ids && vals) {
        N3k0ParamKv items[64];
        for (int i = 0; i < n; i++) {
            items[i].id = (int)ids[i];
            items[i].val = (double)vals[i];
        }
        pthread_rwlock_rdlock(&g_host_rwlock);
        N3k0Host *h = g_host;
        if (h) n3k0_host_set_params_id_batch(h, items, n);
        pthread_rwlock_unlock(&g_host_rwlock);
    }
    if (ids) (*env)->ReleaseIntArrayElements(env, jIds, ids, JNI_ABORT);
    if (vals) (*env)->ReleaseDoubleArrayElements(env, jVals, vals, JNI_ABORT);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeRelearn(JNIEnv *env, jclass cls) {
    (void)env;
    (void)cls;
    pthread_rwlock_rdlock(&g_host_rwlock);
    N3k0Host *h = g_host;
    if (h) n3k0_host_relearn(h);
    pthread_rwlock_unlock(&g_host_rwlock);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeRecordStart(
    JNIEnv *env, jclass cls, jstring jWet, jstring jDry) {
    (void)cls;
    if (!jWet) return;
    const char *w = (*env)->GetStringUTFChars(env, jWet, NULL);
    const char *d = jDry ? (*env)->GetStringUTFChars(env, jDry, NULL) : NULL;
    if (w) {
        pthread_rwlock_rdlock(&g_host_rwlock);
        N3k0Host *h = g_host;
        if (h) n3k0_host_record_start(h, w, d ? d : "");
        pthread_rwlock_unlock(&g_host_rwlock);
    }
    if (w) (*env)->ReleaseStringUTFChars(env, jWet, w);
    if (d) (*env)->ReleaseStringUTFChars(env, jDry, d);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeRecordStop(JNIEnv *env, jclass cls) {
    (void)env;
    (void)cls;
    pthread_rwlock_rdlock(&g_host_rwlock);
    N3k0Host *h = g_host;
    if (h) n3k0_host_record_stop(h);
    pthread_rwlock_unlock(&g_host_rwlock);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeRvcLoad(
    JNIEnv *env, jclass cls, jstring jV1, jstring jV2, jstring jVec, jstring jFcpe, jstring jIdx) {
    (void)cls;
    const char *v1 = jV1 ? (*env)->GetStringUTFChars(env, jV1, NULL) : NULL;
    const char *v2 = jV2 ? (*env)->GetStringUTFChars(env, jV2, NULL) : NULL;
    const char *vc = jVec ? (*env)->GetStringUTFChars(env, jVec, NULL) : NULL;
    const char *fc = jFcpe ? (*env)->GetStringUTFChars(env, jFcpe, NULL) : NULL;
    const char *ix = jIdx ? (*env)->GetStringUTFChars(env, jIdx, NULL) : NULL;
    pthread_rwlock_rdlock(&g_host_rwlock);
    N3k0Host *h = g_host;
    if (h) n3k0_host_rvc_load(h, v1 ? v1 : "", v2 ? v2 : "", vc ? vc : "", fc ? fc : "", ix ? ix : "");
    pthread_rwlock_unlock(&g_host_rwlock);
    if (v1) (*env)->ReleaseStringUTFChars(env, jV1, v1);
    if (v2) (*env)->ReleaseStringUTFChars(env, jV2, v2);
    if (vc) (*env)->ReleaseStringUTFChars(env, jVec, vc);
    if (fc) (*env)->ReleaseStringUTFChars(env, jFcpe, fc);
    if (ix) (*env)->ReleaseStringUTFChars(env, jIdx, ix);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeRvcUnload(JNIEnv *env, jclass cls) {
    (void)env;
    (void)cls;
    pthread_rwlock_rdlock(&g_host_rwlock);
    N3k0Host *h = g_host;
    if (h) n3k0_host_rvc_unload(h);
    pthread_rwlock_unlock(&g_host_rwlock);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativePushCapture(
    JNIEnv *env, jclass cls, jobject jBuf, jint frames, jint sampleRate) {
    (void)cls;
    if (!jBuf || frames <= 0) return;
    const float *ptr = (const float *)(*env)->GetDirectBufferAddress(env, jBuf);
    jlong cap = (*env)->GetDirectBufferCapacity(env, jBuf);
    if (!ptr || cap < (jlong)frames * (jlong)sizeof(float)) return;
    n3k0_android_bridge_push_input(ptr, (size_t)frames, (int)sampleRate);
}

JNIEXPORT jint JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativePopOutput(
    JNIEnv *env, jclass cls, jobject jBuf, jint frames, jint sampleRate) {
    (void)cls;
    if (!jBuf || frames <= 0) return 0;
    float *ptr = (float *)(*env)->GetDirectBufferAddress(env, jBuf);
    jlong cap = (*env)->GetDirectBufferCapacity(env, jBuf);
    if (!ptr || cap < (jlong)frames * (jlong)sizeof(float)) return 0;
    return (jint)n3k0_android_bridge_pop_output(ptr, (size_t)frames, (int)sampleRate);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeSetMonitorAllowed(
    JNIEnv *env, jclass cls, jboolean allowed) {
    (void)env;
    (void)cls;
    n3k0_android_bridge_set_monitor_allowed(allowed ? 1 : 0);
}

JNIEXPORT void JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeSetCaptureSilenced(
    JNIEnv *env, jclass cls, jboolean silenced) {
    (void)env;
    (void)cls;
    n3k0_android_bridge_set_capture_silenced(silenced ? 1 : 0);
}

JNIEXPORT jint JNICALL
Java_com_n3k0_voicechanger_bridge_NativeBridge_nativeGetCaptureSampleRate(
    JNIEnv *env, jclass cls) {
    (void)env;
    (void)cls;
    return (jint)n3k0_android_bridge_get_capture_sr();
}

#endif /* __ANDROID__ */

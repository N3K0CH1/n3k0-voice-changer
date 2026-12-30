/* ------------------------------------------------------------------ */
/* N3K0 Windows WASAPI + WebRTC AEC3 + Sample Player Translation Unit */
/* Uses miniaudio declarations only (implementation lives in          */
/* src/n3k0_miniaudio.c) and passes WinAudioSession* via pUserData    */
/* so zero session rings or device handles live in static globals.    */
/* ------------------------------------------------------------------ */
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif

#include <ctype.h>
#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>
#include <shellapi.h>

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

#ifdef N3K0_HAVE_AEC
#include "aec_win.h"
#endif

#include "n3k0_params.h"
#include "rt_ring.h"
#include "n3k0_win_audio.h"

/* Boost Windows DSP processing thread to MMCSS "Pro Audio" so games never starve it */
typedef HANDLE(WINAPI *fn_av_set_mm)(LPCWSTR, LPDWORD);
typedef BOOL(WINAPI *fn_av_revert_mm)(HANDLE);
typedef struct {
    HMODULE mod;
    HANDLE task;
    fn_av_revert_mm revert;
} WinMmcss;

static void win_mmcss_begin(WinMmcss *m) {
    memset(m, 0, sizeof(*m));
#ifdef LOAD_LIBRARY_SEARCH_SYSTEM32
    m->mod = LoadLibraryExW(L"avrt.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
#else
    m->mod = LoadLibraryW(L"avrt.dll");
#endif
    if (!m->mod) return;
    fn_av_set_mm set_fn = (fn_av_set_mm)(void *)GetProcAddress(m->mod, "AvSetMmThreadCharacteristicsW");
    m->revert = (fn_av_revert_mm)(void *)GetProcAddress(m->mod, "AvRevertMmThreadCharacteristics");
    if (set_fn) {
        DWORD idx = 0;
        m->task = set_fn(L"Pro Audio", &idx);
    }
}

static void win_mmcss_end(WinMmcss *m) {
    if (m->task && m->revert) m->revert(m->task);
    if (m->mod) FreeLibrary(m->mod);
    memset(m, 0, sizeof(*m));
}

struct WinAudioSession {
    WinMmcss mmcss;
    ma_context ctx;
    ma_device dev_in;
    ma_device dev_out;
    ma_device dev_mon;
    ma_device dev_loop;
    int has_mon;
    int has_loop;
#ifdef N3K0_HAVE_AEC
    AecState *aec;
    RtRing aec_ref;
    int aec_idle_blocks;
    int loop_stopped_ticks;
#endif
    RtRing in_ring;
    RtRing out_ring;
    RtRing mon_ring;
    pthread_mutex_t wake_lock;
    HANDLE in_wake_ev;     /* atomic */
    int mon_enabled;       /* atomic */
    uint32_t mon_gain_bits;/* atomic IEEE-754 float bits */
    float mon_gain_sm;     /* consumer-owned 5 ms smooth monitor gain ramp */
    int prev_mon_on;
    int low_latency;
    uint32_t cap_quantum;  /* atomic: observed WASAPI capture burst size */
    uint32_t out_quantum;  /* atomic: observed WASAPI playback burst size */
    unsigned in_target_samples;
    unsigned in_high_samples;
    unsigned out_target_samples;
    double io_ema;
};

static int ci_contains(const char *hay, const char *needle) {
    if (!needle || !*needle) return 0;
    size_t nlen = strlen(needle);
    for (const char *p = hay; *p; p++) {
        size_t i = 0;
        while (i < nlen && p[i] && tolower((unsigned char)p[i]) == tolower((unsigned char)needle[i])) i++;
        if (i == nlen) return 1;
    }
    return 0;
}

static int win_is_virtual_cap_name(const char *name) {
    if (!name || !*name) return 0;
    return ci_contains(name, "cable output") ||
           ci_contains(name, "virtual microphone") ||
           ci_contains(name, "virtual mic driver");
}

static int win_is_virtual_play_name(const char *name) {
    if (!name || !*name) return 0;
    return ci_contains(name, "cable input") ||
           ci_contains(name, "virtual speaker") ||
           ci_contains(name, "virtual drivers") ||
           ci_contains(name, "virtual audio driver");
}

static const ma_device_id *win_find_device_filtered_ex(const ma_device_info *list, ma_uint32 count,
                                                       const char *wanted, int (*reject_fn)(const char *),
                                                       int *rejected_out) {
    if (rejected_out) *rejected_out = 0;
    if (!wanted || !*wanted) return NULL;
    for (ma_uint32 i = 0; i < count; i++) {
        if (!strcmp(list[i].name, wanted)) {
            if (reject_fn && reject_fn(list[i].name)) {
                if (rejected_out) *rejected_out = 1;
                return NULL;
            }
            return &list[i].id;
        }
    }
    int matched_rejected = 0;
    for (ma_uint32 i = 0; i < count; i++) {
        if (ci_contains(list[i].name, wanted)) {
            if (reject_fn && reject_fn(list[i].name)) {
                matched_rejected = 1;
                continue;
            }
            return &list[i].id;
        }
    }
    if (rejected_out && matched_rejected) *rejected_out = 1;
    return NULL;
}

static const ma_device_id *win_find_device_filtered(const ma_device_info *list, ma_uint32 count,
                                                    const char *wanted, int (*reject_fn)(const char *)) {
    return win_find_device_filtered_ex(list, count, wanted, reject_fn, NULL);
}

static const ma_device_id *win_find_device(const ma_device_info *list, ma_uint32 count, const char *wanted) {
    return win_find_device_filtered(list, count, wanted, NULL);
}

static const ma_device_id *win_find_non_virtual_default_or_first(const ma_device_info *list, ma_uint32 count,
                                                                 int (*reject_fn)(const char *)) {
    for (ma_uint32 i = 0; i < count; i++) {
        if (list[i].isDefault && (!reject_fn || !reject_fn(list[i].name))) return &list[i].id;
    }
    for (ma_uint32 i = 0; i < count; i++) {
        if (!reject_fn || !reject_fn(list[i].name)) return &list[i].id;
    }
    return NULL;
}

static void win_cap_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)out;
    WinAudioSession *wa = (WinAudioSession *)dev->pUserData;
    if (!wa || !in || frames == 0) return;
    __atomic_store_n(&wa->cap_quantum, (uint32_t)frames, __ATOMIC_RELAXED);
    unsigned max_keep = (unsigned)frames * 3u;
    if (max_keep < 6144u) max_keep = 6144u;
    if (max_keep >= RT_RING_CAP) max_keep = RT_RING_CAP - 1u;
    rt_ring_push(&wa->in_ring, (const float *)in, (unsigned)frames, max_keep);
    HANDLE ev = __atomic_load_n(&wa->in_wake_ev, __ATOMIC_ACQUIRE);
    if (ev && rt_ring_count(&wa->in_ring) >= BLOCK_SIZE) SetEvent(ev);
}

#ifdef N3K0_HAVE_AEC
static void win_loop_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)out;
    WinAudioSession *wa = (WinAudioSession *)dev->pUserData;
    if (!wa || !in || frames == 0) return;
    rt_ring_push(&wa->aec_ref, (const float *)in, (unsigned)frames, 6144u);
}
#endif

static void win_out_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)in;
    WinAudioSession *wa = (WinAudioSession *)dev->pUserData;
    if (!wa || !out || frames == 0) return;
    __atomic_store_n(&wa->out_quantum, (uint32_t)frames, __ATOMIC_RELAXED);
    uint32_t cq = __atomic_load_n(&wa->cap_quantum, __ATOMIC_RELAXED);
    uint32_t qmax = (uint32_t)frames > cq ? (uint32_t)frames : cq;
    if (qmax > 4096u) qmax = 4096u;
    double tgt = (double)wa->out_target_samples;
    double qmin = (double)qmax + (wa->low_latency ? 128.0 : 256.0);
    if (qmin > tgt) tgt = qmin;
    rt_ring_pop_play_stereo(&wa->out_ring, (float *)out, (unsigned)frames, 1.0f,
                            tgt, 512u, 1024u);
}

static void win_mon_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)in;
    WinAudioSession *wa = (WinAudioSession *)dev->pUserData;
    if (!wa || !out || frames == 0) return;
    float *o = (float *)out;
    uint32_t cq = __atomic_load_n(&wa->cap_quantum, __ATOMIC_RELAXED);
    uint32_t qmax = (uint32_t)frames > cq ? (uint32_t)frames : cq;
    if (qmax > 4096u) qmax = 4096u;
    double tgt = (double)wa->out_target_samples;
    if ((double)qmax + 256.0 > tgt) tgt = (double)qmax + 256.0;
    /* 3-state atomic monitor gate: 0 = off (fade & discard), 1 = prefilling, 2 = live */
    int mst = __atomic_load_n(&wa->mon_enabled, __ATOMIC_ACQUIRE);
    float gain = n3k0_load_f32_bits(&wa->mon_gain_bits);
    if (!isfinite(gain) || gain < 0.0f) gain = 0.0f;
    if (gain > 4.0f) gain = 4.0f;
    float tgt_g = (mst == 2) ? gain : 0.0f;
    if (mst != 2 && wa->mon_gain_sm <= 1e-4f) {
        wa->mon_gain_sm = 0.0f;
        if (mst == 0) rt_ring_consumer_discard(&wa->mon_ring, tgt);
        memset(o, 0, (size_t)frames * 2 * sizeof(float));
        return;
    }
    rt_ring_pop_play_stereo(&wa->mon_ring, o, (unsigned)frames, 1.0f,
                            tgt, 512u, 1024u);
    const float alpha = 0.00416f; /* ~5 ms @ 48 kHz */
    float g = wa->mon_gain_sm;
    for (ma_uint32 i = 0; i < frames; i++) {
        g += alpha * (tgt_g - g);
        o[2u * i] *= g;
        o[2u * i + 1u] *= g;
    }
    if (mst != 2 && g <= 1e-4f) {
        g = 0.0f;
        if (mst == 0) rt_ring_consumer_discard(&wa->mon_ring, tgt);
    }
    wa->mon_gain_sm = g;
}

static void win_set_err(char *err_buf, size_t err_cap, const char *msg) {
    if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "%s", msg ? msg : "");
}

WinAudioSession *n3k0_win_audio_open(const char *in_dev, const char *out_dev, const char *mon_dev,
                                     int low_latency, int echo_cancel, N3k0WinWarnFn warn_cb,
                                     void *warn_user, int *out_rc, char *err_buf, size_t err_cap) {
    if (out_rc) *out_rc = 0;
    win_set_err(err_buf, err_cap, "");
    WinAudioSession *wa = (WinAudioSession *)calloc(1, sizeof(WinAudioSession));
    if (!wa) {
        if (out_rc) *out_rc = 4;
        win_set_err(err_buf, err_cap, "out of memory allocating WinAudioSession");
        return NULL;
    }
    pthread_mutex_init(&wa->wake_lock, NULL);
    win_mmcss_begin(&wa->mmcss);

    ma_backend backends[] = {ma_backend_wasapi};
    if (ma_context_init(backends, 1, NULL, &wa->ctx) != MA_SUCCESS) {
        if (out_rc) *out_rc = 1;
        win_set_err(err_buf, err_cap, "cannot initialize WASAPI context");
        win_mmcss_end(&wa->mmcss);
        pthread_mutex_destroy(&wa->wake_lock);
        free(wa);
        return NULL;
    }
    ma_device_info *play = NULL, *cap = NULL;
    ma_uint32 nplay = 0, ncap = 0;
    if (ma_context_get_devices(&wa->ctx, &play, &nplay, &cap, &ncap) != MA_SUCCESS) {
        if (out_rc) *out_rc = 1;
        win_set_err(err_buf, err_cap, "cannot enumerate WASAPI devices");
        ma_context_uninit(&wa->ctx);
        win_mmcss_end(&wa->mmcss);
        pthread_mutex_destroy(&wa->wake_lock);
        free(wa);
        return NULL;
    }
    if (win_is_virtual_cap_name(in_dev)) {
        if (out_rc) *out_rc = 2;
        win_set_err(err_buf, err_cap, "refusing to capture virtual microphone (would cause feedback loop)");
        ma_context_uninit(&wa->ctx);
        win_mmcss_end(&wa->mmcss);
        pthread_mutex_destroy(&wa->wake_lock);
        free(wa);
        return NULL;
    }
    int in_rejected_virtual = 0;
    const ma_device_id *in_id = !strcmp(in_dev, "default")
        ? win_find_non_virtual_default_or_first(cap, ncap, win_is_virtual_cap_name)
        : win_find_device_filtered_ex(cap, ncap, in_dev, win_is_virtual_cap_name, &in_rejected_virtual);
    if (!in_id) {
        if (out_rc) *out_rc = 2;
        if (in_rejected_virtual) {
            win_set_err(err_buf, err_cap, "refusing to capture virtual microphone (would cause feedback loop)");
        } else if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "microphone not found: %s", in_dev);
        }
        ma_context_uninit(&wa->ctx);
        win_mmcss_end(&wa->mmcss);
        pthread_mutex_destroy(&wa->wake_lock);
        free(wa);
        return NULL;
    }
    const ma_device_id *out_id = win_find_device(play, nplay, out_dev);
    if (!out_id) {
        if (out_rc) *out_rc = 3;
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "virtual output not found: %s (install VB-Cable)", out_dev);
        }
        ma_context_uninit(&wa->ctx);
        win_mmcss_end(&wa->mmcss);
        pthread_mutex_destroy(&wa->wake_lock);
        free(wa);
        return NULL;
    }
    const ma_device_id *mon_id = NULL;
    if (mon_dev && mon_dev[0]) {
        if (!strcmp(mon_dev, "default")) {
            mon_id = win_find_non_virtual_default_or_first(play, nplay, win_is_virtual_play_name);
        } else {
            mon_id = win_find_device_filtered(play, nplay, mon_dev, win_is_virtual_play_name);
        }
        if (mon_id && memcmp(mon_id, out_id, sizeof(*out_id)) == 0) {
            if (warn_cb) warn_cb("ignoring monitor device matching virtual output (would double audio)", warn_user);
            mon_id = NULL;
        } else if (!mon_id) {
            char msg[640];
            snprintf(msg, sizeof(msg), "monitor device not found: %s", mon_dev);
            if (warn_cb) warn_cb(msg, warn_user);
        }
    }

    wa->low_latency = low_latency ? 1 : 0;
    uint32_t init_q = low_latency ? 256u : 480u;
    __atomic_store_n(&wa->cap_quantum, init_q, __ATOMIC_RELAXED);
    __atomic_store_n(&wa->out_quantum, init_q, __ATOMIC_RELAXED);
    wa->in_target_samples = (low_latency && !echo_cancel) ? 256u : 512u;
    wa->in_high_samples = wa->in_target_samples + 768u;
    wa->out_target_samples = low_latency ? 384u : (unsigned)(BLOCK_SIZE * 3);
    rt_ring_init(&wa->in_ring, (double)wa->in_target_samples);
    rt_ring_init(&wa->out_ring, (double)wa->out_target_samples);
    rt_ring_init(&wa->mon_ring, (double)wa->out_target_samples);
    __atomic_store_n(&wa->mon_enabled, 0, __ATOMIC_RELEASE);
#ifdef N3K0_HAVE_AEC
    rt_ring_init(&wa->aec_ref, 512.0);
#endif
    rt_ring_push_zeros(&wa->out_ring, wa->out_target_samples, 6144u);
    rt_ring_push_zeros(&wa->mon_ring, wa->out_target_samples, 6144u);
    wa->io_ema = (double)wa->out_target_samples;

    ma_device_config c_in = ma_device_config_init(ma_device_type_capture);
    c_in.capture.pDeviceID = in_id;
    c_in.capture.format = ma_format_f32;
    c_in.capture.channels = 1;
    c_in.sampleRate = SAMPLE_RATE;
    c_in.periodSizeInFrames = BLOCK_SIZE;
    if (low_latency) c_in.periods = 2;
    c_in.dataCallback = win_cap_cb;
    c_in.pUserData = wa;
    if (ma_device_init(&wa->ctx, &c_in, &wa->dev_in) != MA_SUCCESS) {
        if (out_rc) *out_rc = 2;
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "cannot open microphone '%s'", in_dev);
        ma_context_uninit(&wa->ctx);
        win_mmcss_end(&wa->mmcss);
        pthread_mutex_destroy(&wa->wake_lock);
        free(wa);
        return NULL;
    }

    ma_device_config c_out = ma_device_config_init(ma_device_type_playback);
    c_out.playback.pDeviceID = out_id;
    c_out.playback.format = ma_format_f32;
    c_out.playback.channels = 2;
    c_out.sampleRate = SAMPLE_RATE;
    c_out.periodSizeInFrames = BLOCK_SIZE;
    if (low_latency) c_out.periods = 2;
    c_out.dataCallback = win_out_cb;
    c_out.pUserData = wa;
    if (ma_device_init(&wa->ctx, &c_out, &wa->dev_out) != MA_SUCCESS) {
        if (out_rc) *out_rc = 3;
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "cannot open virtual output '%s'", out_dev);
        ma_device_uninit(&wa->dev_in);
        ma_context_uninit(&wa->ctx);
        win_mmcss_end(&wa->mmcss);
        pthread_mutex_destroy(&wa->wake_lock);
        free(wa);
        return NULL;
    }

    if (mon_id) {
        ma_device_config c_mon = ma_device_config_init(ma_device_type_playback);
        c_mon.playback.pDeviceID = mon_id;
        c_mon.playback.format = ma_format_f32;
        c_mon.playback.channels = 2;
        c_mon.sampleRate = SAMPLE_RATE;
        c_mon.periodSizeInFrames = BLOCK_SIZE;
        c_mon.dataCallback = win_mon_cb;
        c_mon.pUserData = wa;
        if (ma_device_init(&wa->ctx, &c_mon, &wa->dev_mon) == MA_SUCCESS) wa->has_mon = 1;
        else if (warn_cb) warn_cb("monitor device unavailable", warn_user);
    }

    if (echo_cancel) {
#ifdef N3K0_HAVE_AEC
        const ma_device_id *loop_id = wa->has_mon
            ? mon_id
            : win_find_non_virtual_default_or_first(play, nplay, win_is_virtual_play_name);
        if (loop_id && memcmp(loop_id, out_id, sizeof(*out_id)) == 0) loop_id = NULL;
        if (!loop_id) {
            if (warn_cb) warn_cb("no non-virtual speaker found for echo cancellation loopback", warn_user);
        } else {
            wa->aec = aec_new(SAMPLE_RATE);
            if (wa->aec) {
                ma_device_config c_loop = ma_device_config_init(ma_device_type_loopback);
                c_loop.capture.pDeviceID = loop_id;
                c_loop.capture.format = ma_format_f32;
                c_loop.capture.channels = 1;
                c_loop.sampleRate = SAMPLE_RATE;
                c_loop.periodSizeInFrames = BLOCK_SIZE;
                c_loop.dataCallback = win_loop_cb;
                c_loop.pUserData = wa;
                if (ma_device_init(&wa->ctx, &c_loop, &wa->dev_loop) == MA_SUCCESS) {
                    wa->has_loop = 1;
                } else {
                    if (warn_cb) warn_cb("echo cancellation loopback unavailable", warn_user);
                    aec_free(wa->aec);
                    wa->aec = NULL;
                }
            } else if (warn_cb) {
                warn_cb("echo cancellation init failed", warn_user);
            }
        }
#else
        if (warn_cb) warn_cb("echo cancellation was not compiled into this build", warn_user);
#endif
    }

    HANDLE ev_init = CreateEventW(NULL, FALSE, FALSE, NULL);
    pthread_mutex_lock(&wa->wake_lock);
    __atomic_store_n(&wa->in_wake_ev, ev_init, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&wa->wake_lock);

    if (ma_device_start(&wa->dev_in) != MA_SUCCESS || ma_device_start(&wa->dev_out) != MA_SUCCESS) {
        if (out_rc) *out_rc = 5;
        win_set_err(err_buf, err_cap, "failed to start audio streams");
        n3k0_win_audio_close(wa);
        return NULL;
    }
    if (wa->has_mon && ma_device_start(&wa->dev_mon) != MA_SUCCESS) {
        if (warn_cb) warn_cb("monitor device failed to start", warn_user);
        ma_device_uninit(&wa->dev_mon);
        wa->has_mon = 0;
    }
    if (wa->has_loop && ma_device_start(&wa->dev_loop) != MA_SUCCESS) {
        if (warn_cb) warn_cb("echo cancellation loopback failed to start", warn_user);
        ma_device_uninit(&wa->dev_loop);
        wa->has_loop = 0;
#ifdef N3K0_HAVE_AEC
        if (wa->aec) { aec_free(wa->aec); wa->aec = NULL; }
#endif
    }
    return wa;
}

int n3k0_win_audio_has_aec(const WinAudioSession *wa) {
    return (wa && wa->has_loop) ? 1 : 0;
}

int n3k0_win_audio_wait_block(WinAudioSession *wa, float *in_256, int allow_silence_drop,
                              volatile sig_atomic_t *running, N3k0WinWarnFn warn_cb,
                              void *warn_user, int *out_aec_lost) {
    if (out_aec_lost) *out_aec_lost = 0;
    if (!wa || !in_256) return 1;
    while (__atomic_load_n(running, __ATOMIC_ACQUIRE)) {
        if (!ma_device_is_started(&wa->dev_in)) return -5;
        if (!ma_device_is_started(&wa->dev_out)) return -6;
#ifdef N3K0_HAVE_AEC
        if (wa->has_loop && !ma_device_is_started(&wa->dev_loop)) {
            if (++wa->loop_stopped_ticks >= 25) {
                if (warn_cb) {
                    warn_cb("echo cancellation speaker loopback disconnected; continuing without AEC",
                            warn_user);
                }
                ma_device_uninit(&wa->dev_loop);
                wa->has_loop = 0;
                if (wa->aec) { aec_free(wa->aec); wa->aec = NULL; }
                if (out_aec_lost) *out_aec_lost = 1;
            }
        } else {
            wa->loop_stopped_ticks = 0;
        }
#else
        (void)warn_cb;
        (void)warn_user;
#endif
        if (rt_ring_count(&wa->in_ring) < BLOCK_SIZE) {
            HANDLE ev_w = __atomic_load_n(&wa->in_wake_ev, __ATOMIC_ACQUIRE);
            if (ev_w) WaitForSingleObject(ev_w, 50);
            else Sleep(2);
            continue;
        }
        uint32_t cq = __atomic_load_n(&wa->cap_quantum, __ATOMIC_RELAXED);
        uint32_t oq = __atomic_load_n(&wa->out_quantum, __ATOMIC_RELAXED);
        uint32_t q = cq > oq ? cq : oq;
        if (q > 4096u) q = 4096u;
        unsigned in_tgt = wa->in_target_samples;
        unsigned in_hi = wa->in_high_samples;
        if (q > in_tgt) {
            in_tgt = q;
            in_hi = q + 768u;
        }
        if (rt_ring_pop_cap(&wa->in_ring, in_256, BLOCK_SIZE, in_tgt, in_hi,
                            allow_silence_drop) < BLOCK_SIZE) {
            continue;
        }
#ifdef N3K0_HAVE_AEC
        if (wa->aec && wa->has_loop) {
            float ref[BLOCK_SIZE];
            int in_ms = (int)(rt_ring_count(&wa->in_ring) * 1000u / SAMPLE_RATE);
            int ref_ms = (int)(rt_ring_count(&wa->aec_ref) * 1000u / SAMPLE_RATE);
            int est_ms = in_ms - ref_ms + 16;
            if (est_ms < 8) est_ms = 8;
            if (est_ms > 80) est_ms = 80;
            aec_set_delay_ms(wa->aec, est_ms);
            if (rt_ring_count(&wa->aec_ref) >= BLOCK_SIZE) {
                unsigned rn = rt_ring_pop_raw(&wa->aec_ref, ref, BLOCK_SIZE, 1024u, 512u);
                if (rn > 0u) aec_render(wa->aec, ref, (int)rn);
                wa->aec_idle_blocks = 0;
            } else if (++wa->aec_idle_blocks >= 2) {
                unsigned rn = rt_ring_pop_raw(&wa->aec_ref, ref, BLOCK_SIZE, 1024u, 512u);
                if (rn < BLOCK_SIZE) memset(ref + rn, 0, sizeof(float) * (BLOCK_SIZE - rn));
                aec_render(wa->aec, ref, BLOCK_SIZE);
            }
            aec_process(wa->aec, in_256, BLOCK_SIZE);
        }
#endif
        return 0;
    }
    return 1;
}

void n3k0_win_audio_push_out(WinAudioSession *wa, const float *out_256, int mon_on, float mon_gain) {
    if (!wa || !out_256) return;
    rt_ring_push(&wa->out_ring, out_256, BLOCK_SIZE, 6144u);
    n3k0_store_f32_bits(&wa->mon_gain_bits, mon_gain);
    if (mon_on && wa->has_mon) {
        if (!wa->prev_mon_on) {
            /* Enter state 1 so win_mon_cb stops discarding while we prefill the jitter cushion */
            __atomic_store_n(&wa->mon_enabled, 1, __ATOMIC_SEQ_CST);
            unsigned cur_mon = rt_ring_count(&wa->mon_ring);
            if (cur_mon < wa->out_target_samples)
                rt_ring_push_zeros(&wa->mon_ring, wa->out_target_samples - cur_mon, 6144u);
            rt_ring_push(&wa->mon_ring, out_256, BLOCK_SIZE, 6144u);
            /* Keep state 1 across this first block so any in-flight mst==0 callback finishes before live */
            wa->prev_mon_on = 1;
        } else {
            rt_ring_push(&wa->mon_ring, out_256, BLOCK_SIZE, 6144u);
            __atomic_store_n(&wa->mon_enabled, 2, __ATOMIC_RELEASE);
        }
    } else {
        __atomic_store_n(&wa->mon_enabled, 0, __ATOMIC_RELEASE);
        wa->prev_mon_on = 0;
    }
    double cur_fill = (double)(rt_ring_count(&wa->in_ring) + rt_ring_count(&wa->out_ring));
    wa->io_ema += 0.04 * (cur_fill - wa->io_ema);
}

double n3k0_win_audio_io_lat_samples(const WinAudioSession *wa) {
    return wa ? wa->io_ema : (double)(BLOCK_SIZE * 3);
}

uint32_t n3k0_win_audio_xruns(const WinAudioSession *wa) {
    if (!wa) return 0u;
    return __atomic_load_n(&wa->in_ring.recoveries, __ATOMIC_RELAXED) +
           __atomic_load_n(&wa->in_ring.producer_drops, __ATOMIC_RELAXED) +
           __atomic_load_n(&wa->out_ring.recoveries, __ATOMIC_RELAXED) +
           __atomic_load_n(&wa->out_ring.producer_drops, __ATOMIC_RELAXED) +
           __atomic_load_n(&wa->out_ring.underruns, __ATOMIC_RELAXED);
}

void n3k0_win_audio_wake(WinAudioSession *wa) {
    if (!wa) return;
    pthread_mutex_lock(&wa->wake_lock);
    HANDLE ev = __atomic_load_n(&wa->in_wake_ev, __ATOMIC_ACQUIRE);
    if (ev) SetEvent(ev);
    pthread_mutex_unlock(&wa->wake_lock);
}

void n3k0_win_audio_close(WinAudioSession *wa) {
    if (!wa) return;
    __atomic_store_n(&wa->mon_enabled, 0, __ATOMIC_RELEASE);
    if (wa->has_loop) ma_device_uninit(&wa->dev_loop);
#ifdef N3K0_HAVE_AEC
    if (wa->aec) { aec_free(wa->aec); wa->aec = NULL; }
#endif
    if (wa->has_mon) ma_device_uninit(&wa->dev_mon);
    ma_device_uninit(&wa->dev_out);
    ma_device_uninit(&wa->dev_in);
    pthread_mutex_lock(&wa->wake_lock);
    HANDLE ev_done = __atomic_load_n(&wa->in_wake_ev, __ATOMIC_RELAXED);
    __atomic_store_n(&wa->in_wake_ev, NULL, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&wa->wake_lock);
    if (ev_done) CloseHandle(ev_done);
    ma_context_uninit(&wa->ctx);
    win_mmcss_end(&wa->mmcss);
    pthread_mutex_destroy(&wa->wake_lock);
    free(wa);
}

static int win_buf_append_str(char *buf, size_t cap, size_t *pos, const char *s) {
    size_t n = strlen(s);
    if (*pos + n >= cap) return -1;
    memcpy(buf + *pos, s, n);
    *pos += n;
    buf[*pos] = '\0';
    return 0;
}

static int win_buf_append_json_str(char *buf, size_t cap, size_t *pos, const char *s) {
    if (win_buf_append_str(buf, cap, pos, "\"") != 0) return -1;
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        char esc[8];
        if (*p == '"' || *p == '\\') {
            esc[0] = '\\';
            esc[1] = (char)*p;
            esc[2] = '\0';
            if (win_buf_append_str(buf, cap, pos, esc) != 0) return -1;
        } else if (*p < 0x20) {
            snprintf(esc, sizeof(esc), "\\u%04x", (unsigned)*p);
            if (win_buf_append_str(buf, cap, pos, esc) != 0) return -1;
        } else {
            esc[0] = (char)*p;
            esc[1] = '\0';
            if (win_buf_append_str(buf, cap, pos, esc) != 0) return -1;
        }
    }
    return win_buf_append_str(buf, cap, pos, "\"");
}

int n3k0_win_list_devices_json(char *json_buf, size_t buf_cap) {
    if (!json_buf || buf_cap < 32) return -1;
    ma_context ctx;
    ma_backend backends[] = {ma_backend_wasapi};
    if (ma_context_init(backends, 1, NULL, &ctx) != MA_SUCCESS) return -1;
    ma_device_info *play = NULL, *cap = NULL;
    ma_uint32 nplay = 0, ncap = 0;
    if (ma_context_get_devices(&ctx, &play, &nplay, &cap, &ncap) != MA_SUCCESS) {
        ma_context_uninit(&ctx);
        return -1;
    }
    size_t pos = 0;
    json_buf[0] = '\0';
    int err = win_buf_append_str(json_buf, buf_cap, &pos, "{\"sources\":[");
    for (ma_uint32 i = 0; !err && i < ncap; i++) {
        if (i > 0) err = win_buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, "[");
        if (!err) err = win_buf_append_json_str(json_buf, buf_cap, &pos, cap[i].name);
        if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = win_buf_append_json_str(json_buf, buf_cap, &pos, cap[i].name);
        if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, "]");
    }
    if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, "],\"sinks\":[");
    for (ma_uint32 i = 0; !err && i < nplay; i++) {
        if (i > 0) err = win_buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, "[");
        if (!err) err = win_buf_append_json_str(json_buf, buf_cap, &pos, play[i].name);
        if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = win_buf_append_json_str(json_buf, buf_cap, &pos, play[i].name);
        if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, "]");
    }
    if (!err) err = win_buf_append_str(json_buf, buf_cap, &pos, "]}");
    ma_context_uninit(&ctx);
    return err ? -1 : 0;
}

/* ---- Native In-Memory Windows Sample Player ---- */
typedef struct {
    pthread_mutex_t lock;
    int initialized;
    ma_context ctx;
    ma_device dev;
    float *pcm;
    size_t total;
    size_t start_frame;
    size_t cursor;           /* atomic */
    uint32_t gain_bits;      /* atomic IEEE-754 float */
    int playing;             /* atomic */
    int drain_blocks;        /* atomic */
    ULONGLONG stopped_since; /* protected by lock */
} WinSamplePlayer;

static WinSamplePlayer g_win_sp = {.lock = PTHREAD_MUTEX_INITIALIZER};

static void win_sp_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)in;
    WinSamplePlayer *sp = (WinSamplePlayer *)dev->pUserData;
    if (!sp || !out || frames == 0) return;
    float *dst = (float *)out;
    size_t cur = __atomic_load_n(&sp->cursor, __ATOMIC_ACQUIRE);
    size_t tot = sp->total;
    float gain = n3k0_load_f32_bits(&sp->gain_bits);
    if (!sp->pcm || cur >= tot || !__atomic_load_n(&sp->playing, __ATOMIC_ACQUIRE)) {
        memset(dst, 0, (size_t)frames * 2u * sizeof(float));
        if (cur >= tot) {
            int dr = __atomic_fetch_add(&sp->drain_blocks, 1, __ATOMIC_RELAXED) + 1;
            if (dr >= 3) __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
        }
        return;
    }
    ma_uint32 i = 0;
    for (; i < frames && cur < tot; i++, cur++) {
        float raw = sp->pcm[cur];
        float s = (isfinite(raw) ? raw : 0.0f) * gain;
        if (!isfinite(s)) s = 0.0f;
        size_t rel = cur >= sp->start_frame ? (cur - sp->start_frame) : 0u;
        if (rel < 64u) s *= (float)rel / 64.0f;
        if (tot - cur <= 64u) s *= (float)(tot - cur) / 64.0f;
        dst[2u * i] = s;
        dst[2u * i + 1u] = s;
    }
    if (i < frames) memset(dst + 2u * i, 0, (size_t)(frames - i) * 2u * sizeof(float));
    __atomic_store_n(&sp->cursor, cur, __ATOMIC_RELEASE);
}

static void win_sp_stop_locked(void) {
    __atomic_store_n(&g_win_sp.playing, 0, __ATOMIC_RELEASE);
    if (g_win_sp.initialized) {
        ma_device_uninit(&g_win_sp.dev);
        ma_context_uninit(&g_win_sp.ctx);
        g_win_sp.initialized = 0;
    }
    free(g_win_sp.pcm);
    g_win_sp.pcm = NULL;
    g_win_sp.stopped_since = 0;
    __atomic_store_n(&g_win_sp.total, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&g_win_sp.cursor, 0u, __ATOMIC_RELEASE);
}

int n3k0_win_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                             float gain, double start_frac) {
    if (!pcm || n_samples == 0 || n_samples > SIZE_MAX / sizeof(float)) return -1;
    pthread_mutex_lock(&g_win_sp.lock);
    win_sp_stop_locked();

    float *copy = (float *)malloc(n_samples * sizeof(float));
    if (!copy) {
        pthread_mutex_unlock(&g_win_sp.lock);
        return -1;
    }
    memcpy(copy, pcm, n_samples * sizeof(float));
    if (!isfinite(start_frac) || start_frac < 0.0) start_frac = 0.0;
    if (start_frac > 0.995) start_frac = 0.995;
    size_t start_f = (size_t)((double)n_samples * start_frac);
    if (start_f >= n_samples) start_f = 0;

    ma_backend backends[] = {ma_backend_wasapi};
    if (ma_context_init(backends, 1, NULL, &g_win_sp.ctx) != MA_SUCCESS) {
        free(copy);
        pthread_mutex_unlock(&g_win_sp.lock);
        return -1;
    }
    const ma_device_id *target_id = NULL;
    {
        ma_device_info *play = NULL, *cap = NULL;
        ma_uint32 nplay = 0, ncap = 0;
        if (ma_context_get_devices(&g_win_sp.ctx, &play, &nplay, &cap, &ncap) == MA_SUCCESS) {
            if (device_name && device_name[0] && strcmp(device_name, "default") != 0) {
                target_id = win_find_device_filtered(play, nplay, device_name, win_is_virtual_play_name);
            }
            if (!target_id) {
                target_id = win_find_non_virtual_default_or_first(play, nplay, win_is_virtual_play_name);
            }
        }
    }
    if (!target_id) {
        ma_context_uninit(&g_win_sp.ctx);
        free(copy);
        pthread_mutex_unlock(&g_win_sp.lock);
        return -1;
    }

    g_win_sp.pcm = copy;
    g_win_sp.start_frame = start_f;
    __atomic_store_n(&g_win_sp.total, n_samples, __ATOMIC_RELEASE);
    __atomic_store_n(&g_win_sp.cursor, start_f, __ATOMIC_RELEASE);
    __atomic_store_n(&g_win_sp.drain_blocks, 0, __ATOMIC_RELEASE);
    float safe_gain = (isfinite(gain) && gain > 0.0f) ? (gain > 8.0f ? 8.0f : gain) : 1.0f;
    n3k0_store_f32_bits(&g_win_sp.gain_bits, safe_gain);
    __atomic_store_n(&g_win_sp.playing, 1, __ATOMIC_RELEASE);

    ma_device_config dc = ma_device_config_init(ma_device_type_playback);
    dc.playback.pDeviceID = target_id;
    dc.playback.format = ma_format_f32;
    dc.playback.channels = 2;
    dc.sampleRate = SAMPLE_RATE;
    dc.periodSizeInFrames = 512;
    dc.dataCallback = win_sp_cb;
    dc.pUserData = &g_win_sp;
    int dev_inited = (ma_device_init(&g_win_sp.ctx, &dc, &g_win_sp.dev) == MA_SUCCESS);
    if (!dev_inited || ma_device_start(&g_win_sp.dev) != MA_SUCCESS) {
        if (dev_inited) ma_device_uninit(&g_win_sp.dev);
        ma_context_uninit(&g_win_sp.ctx);
        free(g_win_sp.pcm);
        g_win_sp.pcm = NULL;
        __atomic_store_n(&g_win_sp.total, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&g_win_sp.cursor, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&g_win_sp.playing, 0, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&g_win_sp.lock);
        return -1;
    }
    g_win_sp.initialized = 1;
    g_win_sp.stopped_since = 0;
    pthread_mutex_unlock(&g_win_sp.lock);
    return 0;
}

void n3k0_win_sample_stop(void) {
    pthread_mutex_lock(&g_win_sp.lock);
    win_sp_stop_locked();
    pthread_mutex_unlock(&g_win_sp.lock);
}

int n3k0_win_sample_is_playing(void) {
    if (!__atomic_load_n(&g_win_sp.playing, __ATOMIC_ACQUIRE)) return 0;
    pthread_mutex_lock(&g_win_sp.lock);
    int alive = __atomic_load_n(&g_win_sp.playing, __ATOMIC_ACQUIRE);
    if (!alive || !g_win_sp.initialized) {
        __atomic_store_n(&g_win_sp.playing, 0, __ATOMIC_RELEASE);
        g_win_sp.stopped_since = 0;
        pthread_mutex_unlock(&g_win_sp.lock);
        return 0;
    }
    if (!ma_device_is_started(&g_win_sp.dev)) {
        ULONGLONG now = GetTickCount64();
        if (g_win_sp.stopped_since == 0) {
            g_win_sp.stopped_since = now;
        } else if (now - g_win_sp.stopped_since >= 500u) {
            __atomic_store_n(&g_win_sp.playing, 0, __ATOMIC_RELEASE);
            g_win_sp.stopped_since = 0;
            pthread_mutex_unlock(&g_win_sp.lock);
            return 0;
        }
    } else {
        g_win_sp.stopped_since = 0;
    }
    pthread_mutex_unlock(&g_win_sp.lock);
    return 1;
}

double n3k0_win_sample_progress_frac(void) {
    size_t tot = __atomic_load_n(&g_win_sp.total, __ATOMIC_ACQUIRE);
    if (tot == 0) return 0.0;
    size_t cur = __atomic_load_n(&g_win_sp.cursor, __ATOMIC_ACQUIRE);
    if (cur >= tot) return 1.0;
    return (double)cur / (double)tot;
}

void n3k0_win_utf8_argv(int *argc_out, char ***argv_out) {
    int wargc = 0;
    LPWSTR *wargv = CommandLineToArgvW(GetCommandLineW(), &wargc);
    if (!wargv || wargc <= 0) return;
    char **uargv = (char **)calloc((size_t)wargc + 1, sizeof(char *));
    if (!uargv) {
        LocalFree(wargv);
        return;
    }
    for (int i = 0; i < wargc; i++) {
        int need = WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, NULL, 0, NULL, NULL);
        if (need > 0) {
            uargv[i] = (char *)malloc((size_t)need);
            if (uargv[i]) WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, uargv[i], need, NULL, NULL);
        }
        if (!uargv[i]) uargv[i] = _strdup("");
    }
    LocalFree(wargv);
    *argc_out = wargc;
    *argv_out = uargv;
}

#else
typedef int n3k0_win_audio_non_windows_stub;
#endif

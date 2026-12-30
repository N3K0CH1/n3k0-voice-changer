/* ------------------------------------------------------------------ */
/* N3K0 Android Real-Time Audio Implementation (NDK AAudio + Bridge)  */
/* Pure C11, zero C++ stdlib overhead, lock-free SPSC RtRing I/O,     */
/* anti-aliased windowed-sinc resampling (8/16/24/32/44.1 <-> 48 kHz) */
/* and RT-safe offloaded headphone-only monitor stream.               */
/* ------------------------------------------------------------------ */
#ifdef __ANDROID__

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include <aaudio/AAudio.h>
#include <android/log.h>
#include <dlfcn.h>
#include <errno.h>
#include <math.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

#include "n3k0_params.h"
#include "n3k0_log.h"
#include "rt_ring.h"
#include "n3k0_android_audio.h"

#define AA_LOG_TAG "N3K0Audio"
#define AA_SINC_TAPS 8
#define AA_SINC_HALF 4
#define AA_MAX_TMP_OUT 4096
#define AA_RS_CARRY_CAP 32
#define AA_RS_PULL_IN_CAP 1024

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

/* ------------------------------------------------------------------ */
/* Anti-aliased 8-tap Blackman-windowed sinc streaming resampler      */
/* Cleanly converts 8/16/24/32/44.1/96/192 kHz <-> 48 kHz with zero   */
/* allocs, exact phase continuity, and bounded stack usage.           */
/* ------------------------------------------------------------------ */
typedef struct {
    int in_sr;
    int out_sr;
    double phase;
    float hist[AA_SINC_TAPS];
    float carry[AA_RS_CARRY_CAP];
    size_t carry_len;
} AaResampler;

static void aa_rs_init(AaResampler *r, int in_sr, int out_sr) {
    memset(r, 0, sizeof(*r));
    r->in_sr = (in_sr >= 8000 && in_sr <= 192000) ? in_sr : SAMPLE_RATE;
    r->out_sr = (out_sr >= 8000 && out_sr <= 192000) ? out_sr : SAMPLE_RATE;
    r->phase = 0.0;
    r->carry_len = 0;
}

static inline float aa_sinc_eval(const float *buf, int base_idx, int total_len, double frac, double cutoff) {
    double sum = 0.0;
    double wsum = 0.0;
    for (int k = -AA_SINC_HALF + 1; k <= AA_SINC_HALF; k++) {
        int idx = base_idx + k;
        float s = (idx >= 0 && idx < total_len) ? buf[idx] : 0.0f;
        double x = (double)k - frac;
        double ax = x * cutoff;
        double sinc = (fabs(ax) < 1e-9) ? 1.0 : (sin(M_PI * ax) / (M_PI * ax));
        /* Blackman window over [-4, +4] */
        double u = (x + (double)AA_SINC_HALF) / (double)AA_SINC_TAPS;
        double win = (u >= 0.0 && u <= 1.0)
            ? (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u))
            : 0.0;
        double w = sinc * win;
        sum += (double)s * w;
        wsum += w;
    }
    return (wsum > 1e-9) ? (float)(sum / wsum) : 0.0f;
}

static size_t aa_rs_process(AaResampler *r, const float *in, size_t n_in,
                            float *out, size_t max_out, size_t *consumed_out) {
    if (consumed_out) *consumed_out = 0;
    if (!r || !in || !out || n_in == 0 || max_out == 0) return 0;
    if (r->in_sr == r->out_sr) {
        size_t n = n_in < max_out ? n_in : max_out;
        memcpy(out, in, n * sizeof(float));
        if (consumed_out) *consumed_out = n;
        return n;
    }

    double step = (double)r->in_sr / (double)r->out_sr;
    double cutoff = (r->out_sr < r->in_sr) ? (0.90 * (double)r->out_sr / (double)r->in_sr) : 0.96;

    size_t produced = 0;
    size_t pos_in = 0;
    while (pos_in < n_in && produced < max_out) {
        size_t chunk = n_in - pos_in;
        if (chunk > 1024u) chunk = 1024u;
        float work[AA_SINC_TAPS + 1024];
        memcpy(work, r->hist, AA_SINC_TAPS * sizeof(float));
        memcpy(work + AA_SINC_TAPS, in + pos_in, chunk * sizeof(float));
        int work_len = AA_SINC_TAPS + (int)chunk;

        double p = r->phase;
        while (p < (double)chunk && produced < max_out) {
            int bi = (int)floor(p);
            double frac = p - (double)bi;
            int center = bi + AA_SINC_HALF;
            float y = aa_sinc_eval(work, center, work_len, frac, cutoff);
            out[produced++] = isfinite(y) ? y : 0.0f;
            p += step;
        }
        size_t chunk_consumed = (p >= (double)chunk) ? chunk : (size_t)floor(p);
        if (chunk_consumed > chunk) chunk_consumed = chunk;
        r->phase = p - (double)chunk_consumed;
        if (r->phase < 0.0) r->phase = 0.0;
        memcpy(r->hist, work + chunk_consumed, AA_SINC_TAPS * sizeof(float));
        pos_in += chunk_consumed;
        if (produced >= max_out) break;
    }
    if (consumed_out) *consumed_out = pos_in;
    return produced;
}

/* Compute safe bounded output chunk size so input pull stays <= AA_RS_PULL_IN_CAP. */
static size_t aa_rs_safe_out_chunk(int in_sr, int out_sr) {
    if (out_sr <= 0 || in_sr <= 0) return 256u;
    size_t c = 512u;
    if (out_sr < in_sr) {
        double lim = floor(960.0 * (double)out_sr / (double)in_sr);
        if (lim < 16.0) lim = 16.0;
        if (lim < (double)c) c = (size_t)lim;
    }
    return c;
}

/* Pull exact `n_frames` resampled mono samples from a 48 kHz RtRing with a SINGLE pop per callback
 * (prevents RtRing sub-chunk sawtooth fill_ema/excess_blocks inflation and BT SCO 16 kHz underrun pumping). */
static size_t aa_rs_pull_ring(AaResampler *r, RtRing *ring, float gain, double target,
                              float *dst, size_t n_frames) {
    if (!r || !ring || !dst || n_frames == 0) return 0;
    double ratio = (double)r->in_sr / (double)r->out_sr;
    double full_tgt = fmax(target, ceil((double)n_frames * ratio) + 256.0);
    if (full_tgt > (double)(RT_RING_CAP - 1024u)) full_tgt = (double)(RT_RING_CAP - 1024u);
    size_t out_pos = 0;
    while (out_pos < n_frames) {
        size_t pass_out = n_frames - out_pos;
        /* Cap each pass so mono48[] stays <= 4096 samples (~16 KB stack), single pass for all normal callbacks */
        size_t max_pass_out = (ratio > 0.0) ? (size_t)floor(3840.0 / ratio) : 1024u;
        if (max_pass_out < 32u) max_pass_out = 32u;
        if (pass_out > max_pass_out) pass_out = max_pass_out;

        double need_d = r->phase + (double)pass_out * ratio;
        size_t want_in = (size_t)ceil(need_d) + 2u;
        if (want_in > 4096u) want_in = 4096u;

        float mono48[4096];
        size_t avail_in = r->carry_len;
        if (avail_in > AA_RS_CARRY_CAP) avail_in = AA_RS_CARRY_CAP;
        if (avail_in > 0) {
            memcpy(mono48, r->carry, avail_in * sizeof(float));
        }
        if (want_in > avail_in) {
            size_t need_pop = want_in - avail_in;
            double eff_tgt = fmax(full_tgt, (double)need_pop + 256.0);
            if (eff_tgt > (double)(RT_RING_CAP - 1024u)) eff_tgt = (double)(RT_RING_CAP - 1024u);
            rt_ring_pop_play_mono(ring, mono48 + avail_in, (unsigned)need_pop, gain, eff_tgt, 512u, 1024u);
            avail_in += need_pop;
        }

        size_t consumed = 0;
        size_t got = aa_rs_process(r, mono48, avail_in, dst + out_pos, pass_out, &consumed);
        size_t rem = (consumed <= avail_in) ? (avail_in - consumed) : 0u;
        if (rem > AA_RS_CARRY_CAP) rem = AA_RS_CARRY_CAP;
        if (rem > 0) {
            memcpy(r->carry, mono48 + consumed, rem * sizeof(float));
        }
        r->carry_len = rem;

        if (got == 0) {
            memset(dst + out_pos, 0, (n_frames - out_pos) * sizeof(float));
            return n_frames;
        }
        out_pos += got;
    }
    return out_pos;
}

/* ------------------------------------------------------------------ */
/* Android Live Audio Session Struct (matches LinuxAudio opaque type) */
/* ------------------------------------------------------------------ */
struct LinuxAudio {
    int is_bridge;      /* 1 = external bridge push/pull, 0 = standalone AAudio */
    int low_latency;
    int echo_cancel;
    int in_device_id;
    int mon_device_id;

    int wake_fd;
    int fatal_err;      /* atomic: 0 = ok, 5 = cap error, 6 = out error */
    int cap_sr;         /* atomic: active input sample rate (e.g. 16000 BT SCO or 48000) */
    int cap_silenced;   /* atomic: set by Kotlin AudioRecordingCallback */

    RtRing in_ring;
    RtRing out_ring;    /* bridge output ring (48 kHz mono) */
    RtRing mon_ring;    /* local headphone monitor ring (48 kHz mono) */

    unsigned in_target;
    unsigned in_high;
    double out_target;
    double mon_target;
    double io_lat_ema;

    /* Standalone AAudio streams & offloaded non-RT monitor worker */
    AAudioStream *cap_stream;
    AAudioStream *mon_stream;
    int mon_open;         /* atomic */
    int mon_enabled;      /* atomic */
    uint32_t mon_gain_bits; /* atomic float bits via n3k0_{load,store}_f32_bits */
    float mon_gain_sm;    /* consumer-owned 5 ms smooth monitor gain ramp */
    int mon_faded_out;    /* atomic: set by RT callback once fade-out reaches 0 */
    int mon_want_state;   /* atomic: desired monitor open/close for worker thread */
    int mon_needs_reopen; /* atomic: set by aa_mon_error_cb on disconnect/error */
    int cap_needs_reopen; /* atomic: set by aa_cap_error_cb on USB-C/BT route disconnect */
    int mon_stop;         /* atomic: tells stream worker thread to exit */
    int mon_wake_fd;      /* non-blocking eventfd for wait-free RT -> worker signaling */
    pthread_t mon_th;
    int mon_th_started;
    pthread_mutex_t mon_lock;

    /* Resamplers (single-producer owned per direction) */
    AaResampler cap_rs;
    AaResampler out_rs;
    AaResampler mon_rs;
    int mon_stream_sr;

    /* Standalone AAudio xrun tracking */
    uint32_t xruns;     /* atomic (monitor stream xruns) */
    uint32_t cap_xruns; /* atomic (capture stream xruns) */
    int mon_pushing;    /* atomic: Dekker guard synchronizing DSP push vs monitor ring reset */
};

/* Global active bridge pointer protected by Dekker refcount for wait-free RT push/pull */
static LinuxAudio *g_bridge_la = NULL;
static int g_bridge_inflight = 0; /* atomic */
static int g_mon_allowed = 0;     /* atomic: 1 only when wired/BT headphones connected */
static int g_last_cap_sr = SAMPLE_RATE;
static int g_last_cap_silenced = 0;

static void aa_wake_fd(int fd) {
    if (fd >= 0) {
        uint64_t one = 1u;
        ssize_t r = write(fd, &one, sizeof(one));
        (void)r;
    }
}

static void aa_drain_fd(int fd) {
    if (fd >= 0) {
        uint64_t v = 0;
        while (read(fd, &v, sizeof(v)) > 0) {}
    }
}

static uint64_t aa_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

static int parse_device_id(const char *s) {
    if (!s || !s[0]) return AAUDIO_UNSPECIFIED;
    if (strncmp(s, "device:", 7) == 0 && s[7] >= '0' && s[7] <= '9') {
        long id = strtol(s + 7, NULL, 10);
        if (id > 0 && id < INT32_MAX) return (int)id;
    }
    return AAUDIO_UNSPECIFIED;
}

/* ---- AAudio RT Callbacks ---- */
static aaudio_data_callback_result_t aa_cap_data_cb(AAudioStream *stream, void *userData,
                                                    void *audioData, int32_t numFrames) {
    (void)stream;
    LinuxAudio *la = (LinuxAudio *)userData;
    if (!la || !audioData || numFrames <= 0) return AAUDIO_CALLBACK_RESULT_CONTINUE;
    const float *in = (const float *)audioData;
    int sr = __atomic_load_n(&la->cap_sr, __ATOMIC_RELAXED);
    if (sr == SAMPLE_RATE) {
        rt_ring_push(&la->in_ring, in, (unsigned)numFrames, 8192u);
    } else {
        if (la->cap_rs.in_sr != sr || la->cap_rs.out_sr != SAMPLE_RATE) {
            aa_rs_init(&la->cap_rs, sr, SAMPLE_RATE);
        }
        float tmp[AA_MAX_TMP_OUT];
        size_t pos = 0;
        while (pos < (size_t)numFrames) {
            size_t chunk = (size_t)numFrames - pos;
            if (chunk > 512u) chunk = 512u;
            size_t got = aa_rs_process(&la->cap_rs, in + pos, chunk, tmp, AA_MAX_TMP_OUT, NULL);
            if (got > 0) rt_ring_push(&la->in_ring, tmp, (unsigned)got, 8192u);
            pos += chunk;
        }
    }
    if (rt_ring_count(&la->in_ring) >= BLOCK_SIZE) {
        aa_wake_fd(la->wake_fd);
    }
    int32_t cx = AAudioStream_getXRunCount(stream);
    if (cx > 0) __atomic_store_n(&la->cap_xruns, (uint32_t)cx, __ATOMIC_RELAXED);
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static void aa_cap_error_cb(AAudioStream *stream, void *userData, aaudio_result_t error) {
    (void)stream;
    LinuxAudio *la = (LinuxAudio *)userData;
    if (!la) return;
    __android_log_print(ANDROID_LOG_WARN, AA_LOG_TAG,
                        "AAudio capture disconnected/error: %s (%d) — scheduling non-RT reopen",
                        AAudio_convertResultToText(error), (int)error);
    /* Reopen seamlessly on USB-C/BT plug-in or unplug instead of killing the live session! */
    __atomic_store_n(&la->cap_needs_reopen, 1, __ATOMIC_RELEASE);
    aa_wake_fd(la->mon_wake_fd);
}

static void aa_apply_shell_attribution(AAudioStreamBuilder *b) {
    if (getuid() != 2000u) return;
    typedef void (*fn_set_pkg_t)(AAudioStreamBuilder *, const char *);
    fn_set_pkg_t fn = (fn_set_pkg_t)dlsym(RTLD_DEFAULT, "AAudioStreamBuilder_setPackageName");
    if (fn) fn(b, "com.android.shell");
}

static aaudio_data_callback_result_t aa_mon_data_cb(AAudioStream *stream, void *userData,
                                                    void *audioData, int32_t numFrames) {
    LinuxAudio *la = (LinuxAudio *)userData;
    if (!la || !audioData || numFrames <= 0) return AAUDIO_CALLBACK_RESULT_CONTINUE;
    float *out_st = (float *)audioData;
    int en = __atomic_load_n(&la->mon_enabled, __ATOMIC_ACQUIRE) &&
             __atomic_load_n(&g_mon_allowed, __ATOMIC_ACQUIRE);
    if (en) __atomic_store_n(&la->mon_faded_out, 0, __ATOMIC_RELEASE);

    float gain = n3k0_load_f32_bits(&la->mon_gain_bits);
    if (!isfinite(gain) || gain < 0.0f) gain = 0.0f;
    if (gain > 4.0f) gain = 4.0f;
    float tgt_g = en ? gain : 0.0f;

    int out_sr = la->mon_stream_sr;
    if (!en && la->mon_gain_sm <= 1e-4f) {
        la->mon_gain_sm = 0.0f;
        rt_ring_consumer_discard(&la->mon_ring, la->mon_target);
        memset(out_st, 0, (size_t)numFrames * 2u * sizeof(float));
        if (__atomic_exchange_n(&la->mon_faded_out, 1, __ATOMIC_ACQ_REL) == 0)
            aa_wake_fd(la->mon_wake_fd);
        return AAUDIO_CALLBACK_RESULT_CONTINUE;
    }

    if (out_sr == SAMPLE_RATE) {
        rt_ring_pop_play_stereo(&la->mon_ring, out_st, (unsigned)numFrames, 1.0f,
                                la->mon_target, 512u, 1024u);
    } else {
        if (la->mon_rs.in_sr != SAMPLE_RATE || la->mon_rs.out_sr != out_sr) {
            aa_rs_init(&la->mon_rs, SAMPLE_RATE, out_sr);
        }
        double cb_tgt = fmax(
            la->mon_target,
            ceil((double)numFrames * (double)SAMPLE_RATE / (double)(out_sr > 0 ? out_sr : SAMPLE_RATE)) + 256.0
        );
        if (cb_tgt > (double)(RT_RING_CAP - 1024u)) cb_tgt = (double)(RT_RING_CAP - 1024u);
        size_t pos = 0;
        while (pos < (size_t)numFrames) {
            size_t chunk = (size_t)numFrames - pos;
            if (chunk > 2048u) chunk = 2048u;
            float tmp_out[2048];
            size_t got = aa_rs_pull_ring(&la->mon_rs, &la->mon_ring, 1.0f, cb_tgt, tmp_out, chunk);
            for (size_t i = 0; i < got; i++) {
                out_st[(pos + i) * 2u] = tmp_out[i];
                out_st[(pos + i) * 2u + 1u] = tmp_out[i];
            }
            for (size_t i = got; i < chunk; i++) {
                out_st[(pos + i) * 2u] = 0.0f;
                out_st[(pos + i) * 2u + 1u] = 0.0f;
            }
            pos += chunk;
        }
    }
    const float sr_eff = (out_sr > 0) ? (float)out_sr : (float)SAMPLE_RATE;
    const float alpha = 1.0f - expf(-1.0f / (0.005f * sr_eff));
    float g = la->mon_gain_sm;
    for (int32_t i = 0; i < numFrames; i++) {
        g += alpha * (tgt_g - g);
        out_st[2 * i] *= g;
        out_st[2 * i + 1] *= g;
    }
    if (!en && g <= 1e-4f) {
        la->mon_gain_sm = 0.0f;
        if (__atomic_exchange_n(&la->mon_faded_out, 1, __ATOMIC_ACQ_REL) == 0)
            aa_wake_fd(la->mon_wake_fd);
    } else {
        la->mon_gain_sm = g;
    }
    int32_t x = AAudioStream_getXRunCount(stream);
    if (x > 0) __atomic_store_n(&la->xruns, (uint32_t)x, __ATOMIC_RELAXED);
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static void aa_mon_error_cb(AAudioStream *stream, void *userData, aaudio_result_t error) {
    (void)stream;
    LinuxAudio *la = (LinuxAudio *)userData;
    if (!la) return;
    __android_log_print(ANDROID_LOG_WARN, AA_LOG_TAG, "AAudio monitor error: %s (%d)",
                        AAudio_convertResultToText(error), (int)error);
    __atomic_store_n(&la->mon_open, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&la->mon_needs_reopen, 1, __ATOMIC_RELEASE);
    aa_wake_fd(la->mon_wake_fd);
}

static int aa_open_monitor_locked(LinuxAudio *la) {
    if (la->mon_stream) return 0;
    AAudioStreamBuilder *b = NULL;
    if (AAudio_createStreamBuilder(&b) != AAUDIO_OK || !b) return -1;
    AAudioStreamBuilder_setDirection(b, AAUDIO_DIRECTION_OUTPUT);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setChannelCount(b, 2);
    AAudioStreamBuilder_setSampleRate(b, SAMPLE_RATE);
    AAudioStreamBuilder_setSharingMode(b, AAUDIO_SHARING_MODE_SHARED);
    AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    AAudioStreamBuilder_setUsage(b, AAUDIO_USAGE_MEDIA);
    aa_apply_shell_attribution(b);
    if (la->mon_device_id != AAUDIO_UNSPECIFIED) {
        AAudioStreamBuilder_setDeviceId(b, la->mon_device_id);
    }
    AAudioStreamBuilder_setDataCallback(b, aa_mon_data_cb, la);
    AAudioStreamBuilder_setErrorCallback(b, aa_mon_error_cb, la);

    AAudioStream *st = NULL;
    aaudio_result_t r = AAudioStreamBuilder_openStream(b, &st);
    AAudioStreamBuilder_delete(b);
    if (r != AAUDIO_OK || !st) return -1;

    int32_t burst = AAudioStream_getFramesPerBurst(st);
    if (burst > 0) {
        AAudioStream_setBufferSizeInFrames(st, burst * (la->low_latency ? 2 : 3));
    }
    la->mon_stream_sr = AAudioStream_getSampleRate(st);
    if (la->mon_stream_sr < 8000 || la->mon_stream_sr > 192000) la->mon_stream_sr = SAMPLE_RATE;
    aa_rs_init(&la->mon_rs, SAMPLE_RATE, la->mon_stream_sr);

    __atomic_store_n(&la->mon_open, 0, __ATOMIC_SEQ_CST);
    while (__atomic_load_n(&la->mon_pushing, __ATOMIC_SEQ_CST) != 0) usleep(50);
    la->mon_gain_sm = 0.0f;
    __atomic_store_n(&la->mon_faded_out, 0, __ATOMIC_RELEASE);
    rt_ring_reset(&la->mon_ring, la->mon_target);
    rt_ring_push_zeros(&la->mon_ring, (unsigned)la->mon_target, 6144u);

    r = AAudioStream_requestStart(st);
    if (r != AAUDIO_OK) {
        AAudioStream_close(st);
        return -1;
    }
    la->mon_stream = st;
    __atomic_store_n(&la->mon_open, 1, __ATOMIC_SEQ_CST);
    return 0;
}

static void aa_close_monitor_locked(LinuxAudio *la) {
    if (!la->mon_stream) return;
    __atomic_store_n(&la->mon_open, 0, __ATOMIC_SEQ_CST);
    while (__atomic_load_n(&la->mon_pushing, __ATOMIC_SEQ_CST) != 0) usleep(50);
    AAudioStream_requestStop(la->mon_stream);
    AAudioStream_close(la->mon_stream);
    la->mon_stream = NULL;
    la->mon_gain_sm = 0.0f;
    __atomic_store_n(&la->mon_faded_out, 1, __ATOMIC_RELEASE);
}

static void aa_close_capture_locked(LinuxAudio *la) {
    if (!la->cap_stream) return;
    AAudioStream_requestStop(la->cap_stream);
    AAudioStream_close(la->cap_stream);
    la->cap_stream = NULL;
}

static int aa_open_capture_locked(LinuxAudio *la, char *err_buf, size_t err_cap) {
    if (la->cap_stream) return 0;
    AAudioStreamBuilder *b = NULL;
    if (AAudio_createStreamBuilder(&b) != AAUDIO_OK || !b) {
        if (err_buf && err_cap) snprintf(err_buf, err_cap, "AAudio_createStreamBuilder failed");
        return -1;
    }
    AAudioStreamBuilder_setDirection(b, AAUDIO_DIRECTION_INPUT);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setChannelCount(b, 1);
    AAudioStreamBuilder_setSampleRate(b, SAMPLE_RATE);
    AAudioStreamBuilder_setSharingMode(b, AAUDIO_SHARING_MODE_SHARED);
    AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    AAudioStreamBuilder_setInputPreset(
        b, la->echo_cancel ? AAUDIO_INPUT_PRESET_VOICE_COMMUNICATION : AAUDIO_INPUT_PRESET_VOICE_RECOGNITION);
    aa_apply_shell_attribution(b);
    if (la->in_device_id != AAUDIO_UNSPECIFIED) {
        AAudioStreamBuilder_setDeviceId(b, la->in_device_id);
    }
    AAudioStreamBuilder_setDataCallback(b, aa_cap_data_cb, la);
    AAudioStreamBuilder_setErrorCallback(b, aa_cap_error_cb, la);

    AAudioStream *st = NULL;
    aaudio_result_t r = AAudioStreamBuilder_openStream(b, &st);
    AAudioStreamBuilder_delete(b);
    if (r != AAUDIO_OK || !st) {
        if (err_buf && err_cap) {
            snprintf(err_buf, err_cap, "AAudio capture open failed: %s", AAudio_convertResultToText(r));
        }
        return -1;
    }

    int32_t actual_sr = AAudioStream_getSampleRate(st);
    if (actual_sr < 8000 || actual_sr > 192000) actual_sr = SAMPLE_RATE;
    __atomic_store_n(&la->cap_sr, actual_sr, __ATOMIC_RELEASE);
    __atomic_store_n(&g_last_cap_sr, actual_sr, __ATOMIC_RELEASE);
    aa_rs_init(&la->cap_rs, actual_sr, SAMPLE_RATE);

    r = AAudioStream_requestStart(st);
    if (r != AAUDIO_OK) {
        if (err_buf && err_cap) {
            snprintf(err_buf, err_cap, "AAudio capture start failed: %s", AAudio_convertResultToText(r));
        }
        AAudioStream_close(st);
        return -1;
    }
    la->cap_stream = st;
    return 0;
}

/* Non-RT worker thread handles all AAudio monitor + capture open/close/reconnect Binder IPC. */
static void *aa_mon_worker_loop(void *arg) {
    LinuxAudio *la = (LinuxAudio *)arg;
    uint64_t next_retry_ms = 0;
    uint64_t next_cap_retry_ms = 0;
    uint64_t mon_close_deadline_ms = 0;
    int cap_retry_cnt = 0;

    while (!__atomic_load_n(&la->mon_stop, __ATOMIC_ACQUIRE)) {
        int want = __atomic_load_n(&la->mon_want_state, __ATOMIC_ACQUIRE);
        int reopen = __atomic_exchange_n(&la->mon_needs_reopen, 0, __ATOMIC_ACQ_REL);
        int cap_reopen = __atomic_exchange_n(&la->cap_needs_reopen, 0, __ATOMIC_ACQ_REL);
        uint64_t now = aa_now_ms();

        pthread_mutex_lock(&la->mon_lock);
        if (!la->is_bridge && (cap_reopen || (!la->cap_stream && cap_retry_cnt > 0))) {
            if (cap_reopen) {
                aa_close_capture_locked(la);
                cap_retry_cnt = 1;
                next_cap_retry_ms = now + 150ULL;
            }
            if (!la->cap_stream && now >= next_cap_retry_ms) {
                if (aa_open_capture_locked(la, NULL, 0) == 0) {
                    __android_log_print(ANDROID_LOG_INFO, AA_LOG_TAG,
                                        "AAudio capture seamlessly reopened after route change (sr=%d)",
                                        __atomic_load_n(&la->cap_sr, __ATOMIC_RELAXED));
                    cap_retry_cnt = 0;
                    next_cap_retry_ms = 0;
                } else {
                    cap_retry_cnt++;
                    if (cap_retry_cnt > 6) {
                        __android_log_print(ANDROID_LOG_ERROR, AA_LOG_TAG,
                                            "AAudio capture reopen exhausted retries — stopping session");
                        cap_retry_cnt = 0;
                        __atomic_store_n(&la->fatal_err, 5, __ATOMIC_RELEASE);
                        aa_wake_fd(la->wake_fd);
                    } else {
                        next_cap_retry_ms = aa_now_ms() + 300ULL;
                    }
                }
            }
        }
        if (reopen && la->mon_stream) {
            aa_close_monitor_locked(la);
            mon_close_deadline_ms = 0;
            next_retry_ms = now + 500ULL;
        }
        int waiting_fade = 0;
        if (want) {
            mon_close_deadline_ms = 0;
            if (!la->mon_stream && now >= next_retry_ms) {
                if (aa_open_monitor_locked(la) != 0) {
                    next_retry_ms = aa_now_ms() + 600ULL;
                } else {
                    next_retry_ms = 0;
                }
            }
        } else {
            if (la->mon_stream) {
                if (!__atomic_load_n(&la->mon_faded_out, __ATOMIC_ACQUIRE)) {
                    if (mon_close_deadline_ms == 0) mon_close_deadline_ms = now + 45ULL;
                    if (now < mon_close_deadline_ms) {
                        waiting_fade = 1;
                    } else {
                        aa_close_monitor_locked(la);
                        mon_close_deadline_ms = 0;
                    }
                } else {
                    aa_close_monitor_locked(la);
                    mon_close_deadline_ms = 0;
                }
            } else {
                mon_close_deadline_ms = 0;
            }
            next_retry_ms = 0;
        }
        int waiting_retry = (want && !la->mon_stream) ? 1 : 0;
        int waiting_cap = (!la->is_bridge && !la->cap_stream && cap_retry_cnt > 0) ? 1 : 0;
        pthread_mutex_unlock(&la->mon_lock);

        int timeout_ms = -1;
        if (waiting_fade) {
            timeout_ms = 10;
        }
        if (waiting_retry) {
            uint64_t rem = (next_retry_ms > now) ? (next_retry_ms - now) : 25ULL;
            int t = rem > 600ULL ? 600 : (int)rem;
            if (t < 25) t = 25;
            if (timeout_ms < 0 || t < timeout_ms) timeout_ms = t;
        }
        if (waiting_cap) {
            uint64_t rem = (next_cap_retry_ms > now) ? (next_cap_retry_ms - now) : 25ULL;
            int t = rem > 400ULL ? 400 : (int)rem;
            if (t < 25) t = 25;
            if (timeout_ms < 0 || t < timeout_ms) timeout_ms = t;
        }

        struct pollfd pfd = {.fd = la->mon_wake_fd, .events = POLLIN};
        int pr = poll(&pfd, 1, timeout_ms);
        if (pr > 0) aa_drain_fd(la->mon_wake_fd);
    }

    pthread_mutex_lock(&la->mon_lock);
    aa_close_capture_locked(la);
    aa_close_monitor_locked(la);
    pthread_mutex_unlock(&la->mon_lock);
    return NULL;
}

/* ------------------------------------------------------------------ */
/* Public n3k0_la_* Interface for n3k0_session.c                      */
/* ------------------------------------------------------------------ */
LinuxAudio *n3k0_la_open(const char *in_dev, const char *out_dev, const char *mon_dev,
                         int low_latency, int echo_cancel, int *out_rc,
                         char *err_buf, size_t err_cap) {
    if (out_rc) *out_rc = 0;
    if (err_buf && err_cap) err_buf[0] = '\0';

    LinuxAudio *la = (LinuxAudio *)calloc(1, sizeof(LinuxAudio));
    if (!la) {
        if (out_rc) *out_rc = 1;
        return NULL;
    }
    la->wake_fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    la->mon_wake_fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    if (la->wake_fd < 0 || la->mon_wake_fd < 0) {
        if (la->wake_fd >= 0) close(la->wake_fd);
        if (la->mon_wake_fd >= 0) close(la->mon_wake_fd);
        free(la);
        if (out_rc) *out_rc = 1;
        return NULL;
    }
    pthread_mutex_init(&la->mon_lock, NULL);

    la->is_bridge = (out_dev && strncmp(out_dev, "bridge:", 7) == 0) ? 1 : 0;
    la->low_latency = low_latency ? 1 : 0;
    la->echo_cancel = echo_cancel ? 1 : 0;
    __atomic_store_n(&g_last_cap_sr, SAMPLE_RATE, __ATOMIC_RELEASE);
    la->in_device_id = parse_device_id(in_dev);
    la->mon_device_id = parse_device_id(mon_dev);

    la->in_target = low_latency ? 256u : 384u;
    la->in_high = low_latency ? 1024u : 1536u;
    la->out_target = low_latency ? 384.0 : 512.0;
    la->mon_target = 512.0;
    la->io_lat_ema = (double)la->in_target + la->out_target;
    __atomic_store_n(&la->cap_sr, SAMPLE_RATE, __ATOMIC_RELEASE);
    __atomic_store_n(&g_last_cap_silenced, 0, __ATOMIC_RELEASE);
    n3k0_store_f32_bits(&la->mon_gain_bits, 1.0f);
    aa_rs_init(&la->cap_rs, SAMPLE_RATE, SAMPLE_RATE);
    aa_rs_init(&la->out_rs, SAMPLE_RATE, SAMPLE_RATE);
    aa_rs_init(&la->mon_rs, SAMPLE_RATE, SAMPLE_RATE);

    rt_ring_init(&la->in_ring, (double)la->in_target);
    rt_ring_init(&la->out_ring, la->out_target);
    rt_ring_init(&la->mon_ring, la->mon_target);

    if (pthread_create(&la->mon_th, NULL, aa_mon_worker_loop, la) != 0) {
        if (err_buf && err_cap > 0)
            snprintf(err_buf, err_cap, "failed to create Android monitor/recovery worker thread");
        pthread_mutex_destroy(&la->mon_lock);
        if (la->wake_fd >= 0) close(la->wake_fd);
        if (la->mon_wake_fd >= 0) close(la->mon_wake_fd);
        free(la);
        if (out_rc) *out_rc = 1;
        return NULL;
    }
    la->mon_th_started = 1;

    if (la->is_bridge) {
        /* Bridge mode: Kotlin UID 2000 AudioRecord pushes input and AudioTrack pulls output */
        rt_ring_push_zeros(&la->out_ring, (unsigned)la->out_target, 6144u);
        __atomic_store_n(&g_bridge_la, la, __ATOMIC_SEQ_CST);
        return la;
    }

    /* Standalone Tier 0 mode: open low-latency AAudio capture stream under mon_lock */
    pthread_mutex_lock(&la->mon_lock);
    int cap_rc = aa_open_capture_locked(la, err_buf, err_cap);
    pthread_mutex_unlock(&la->mon_lock);
    if (cap_rc != 0) {
        n3k0_la_close(la);
        if (out_rc) *out_rc = 5;
        return NULL;
    }
    return la;
}

int n3k0_la_is_pipewire(const LinuxAudio *la) {
    /* On Android, returns 1 when in external bridge mode, 0 when standalone AAudio */
    return la ? la->is_bridge : 0;
}

int n3k0_la_wait_block(LinuxAudio *la, float *in_dst, int allow_silence_drop,
                       volatile sig_atomic_t *running) {
    if (!la || !in_dst || !running) return -1;
    while (__atomic_load_n(running, __ATOMIC_ACQUIRE)) {
        int ferr = __atomic_load_n(&la->fatal_err, __ATOMIC_ACQUIRE);
        if (ferr != 0) return -ferr;

        unsigned avail = rt_ring_count(&la->in_ring);
        if (avail >= BLOCK_SIZE) {
            if (rt_ring_pop_cap(&la->in_ring, in_dst, BLOCK_SIZE, la->in_target, la->in_high,
                                allow_silence_drop) == BLOCK_SIZE) {
                double lat = (double)rt_ring_count(&la->in_ring) +
                             (double)rt_ring_count(la->is_bridge ? &la->out_ring : &la->mon_ring);
                la->io_lat_ema = 0.94 * la->io_lat_ema + 0.06 * lat;
                return 0;
            }
        }
        struct pollfd pfd = {.fd = la->wake_fd, .events = POLLIN};
        int pr = poll(&pfd, 1, 25);
        if (pr > 0) aa_drain_fd(la->wake_fd);
    }
    return 1;
}

void n3k0_la_push_out(LinuxAudio *la, const float *out_src, int mon_on, float mon_gain) {
    if (!la || !out_src) return;
    if (la->is_bridge) {
        rt_ring_push(&la->out_ring, out_src, BLOCK_SIZE, 6144u);
    }
    int allow_mon = (mon_on && __atomic_load_n(&g_mon_allowed, __ATOMIC_ACQUIRE)) ? 1 : 0;
    n3k0_store_f32_bits(&la->mon_gain_bits, mon_gain);
    __atomic_store_n(&la->mon_enabled, allow_mon, __ATOMIC_RELEASE);

    /* Wait-free RT signaling to non-RT monitor worker thread (zero Binder IPC or locks on audio thread) */
    int prev_want = __atomic_exchange_n(&la->mon_want_state, allow_mon, __ATOMIC_ACQ_REL);
    if (prev_want != allow_mon) {
        aa_wake_fd(la->mon_wake_fd);
    }

    int keep_feed = allow_mon || !__atomic_load_n(&la->mon_faded_out, __ATOMIC_ACQUIRE);
    if (keep_feed) {
        __atomic_fetch_add(&la->mon_pushing, 1, __ATOMIC_SEQ_CST);
        if (__atomic_load_n(&la->mon_open, __ATOMIC_SEQ_CST)) {
            rt_ring_push(&la->mon_ring, out_src, BLOCK_SIZE, 6144u);
        }
        __atomic_fetch_sub(&la->mon_pushing, 1, __ATOMIC_RELEASE);
    }
}

double n3k0_la_io_lat_samples(const LinuxAudio *la) {
    return la ? la->io_lat_ema : 512.0;
}

uint32_t n3k0_la_xruns(const LinuxAudio *la) {
    if (!la) return 0u;
    return __atomic_load_n(&la->xruns, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->cap_xruns, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->in_ring.recoveries, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->in_ring.producer_drops, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->out_ring.recoveries, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->out_ring.underruns, __ATOMIC_RELAXED);
}

void n3k0_la_wake(LinuxAudio *la) {
    if (la) aa_wake_fd(la->wake_fd);
}

int n3k0_la_wake_fd(const LinuxAudio *la) {
    return la ? la->wake_fd : -1;
}

void n3k0_la_close(LinuxAudio *la) {
    if (!la) return;
    if (la->is_bridge) {
        __atomic_store_n(&g_bridge_la, NULL, __ATOMIC_SEQ_CST);
        while (__atomic_load_n(&g_bridge_inflight, __ATOMIC_SEQ_CST) != 0) {
            usleep(50);
        }
    }
    /* Stop and join stream worker first so it tears down cap_stream & mon_stream without racing */
    if (la->mon_th_started) {
        __atomic_store_n(&la->mon_stop, 1, __ATOMIC_RELEASE);
        aa_wake_fd(la->mon_wake_fd);
        pthread_join(la->mon_th, NULL);
        la->mon_th_started = 0;
    } else {
        pthread_mutex_lock(&la->mon_lock);
        aa_close_capture_locked(la);
        aa_close_monitor_locked(la);
        pthread_mutex_unlock(&la->mon_lock);
    }
    pthread_mutex_destroy(&la->mon_lock);

    if (la->mon_wake_fd >= 0) {
        close(la->mon_wake_fd);
        la->mon_wake_fd = -1;
    }
    if (la->wake_fd >= 0) {
        close(la->wake_fd);
        la->wake_fd = -1;
    }
    free(la);
}

void n3k0_la_boost_dsp_thread(void) {
    /* Request high audio priority (-16 nice is permitted on Android threads) */
    (void)setpriority(PRIO_PROCESS, 0, -16);
}

void n3k0_la_sanitize_virtual_prefix(char *out, size_t cap) {
    if (out && cap) out[0] = '\0';
}

/* Linux-only graph APIs (Android enumerates devices natively via Kotlin AudioManager) */
int n3k0_la_list_devices_json(char *json_buf, size_t buf_cap) {
    if (!json_buf || buf_cap == 0u) return -1;
    int n = snprintf(json_buf, buf_cap,
                     "{\"sources\":[[\"default\",\"Android Microphone\"]],\"sinks\":[[\"default\",\"Android Output\"]],\"default_source\":\"default\",\"default_sink\":\"default\"}");
    return (n < 0 || (size_t)n >= buf_cap) ? -1 : 0;
}

int n3k0_la_graph_snapshot_json(char *json_buf, size_t buf_cap) {
    if (!json_buf || buf_cap < 32u) return -1;
    snprintf(json_buf, buf_cap, "{\"clients\":[]}");
    return 0;
}

uint64_t n3k0_la_graph_event_seq(void) { return 0u; }
int n3k0_la_set_default_source(const char *source_name) { (void)source_name; return -1; }
int n3k0_la_move_sink_input(uint32_t idx, const char *sink_name) { (void)idx; (void)sink_name; return -1; }
int n3k0_la_move_source_output(uint32_t idx, const char *source_name) { (void)idx; (void)source_name; return -1; }

/* ------------------------------------------------------------------ */
/* Native AAudio In-Memory Sample Player (Test Lab Playback)          */
/* ------------------------------------------------------------------ */
typedef struct {
    pthread_mutex_t lock;
    AAudioStream *stream;
    float *pcm;
    size_t n_samples;    /* atomic */
    size_t pos;          /* atomic */
    float gain;
    int playing;         /* atomic */
    int stream_sr;
    AaResampler rs;
} AaSamplePlayer;

static AaSamplePlayer g_sp = { .lock = PTHREAD_MUTEX_INITIALIZER };

static void aa_sp_error_cb(AAudioStream *stream, void *userData, aaudio_result_t error) {
    (void)stream;
    AaSamplePlayer *sp = (AaSamplePlayer *)userData;
    if (!sp) return;
    __android_log_print(ANDROID_LOG_WARN, AA_LOG_TAG, "AAudio sample player error: %s (%d)",
                        AAudio_convertResultToText(error), (int)error);
    __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
}

static aaudio_data_callback_result_t aa_sp_data_cb(AAudioStream *stream, void *userData,
                                                   void *audioData, int32_t numFrames) {
    (void)stream;
    AaSamplePlayer *sp = (AaSamplePlayer *)userData;
    float *out = (float *)audioData;
    if (!sp || !out || numFrames <= 0) return AAUDIO_CALLBACK_RESULT_STOP;
    if (!__atomic_load_n(&sp->playing, __ATOMIC_ACQUIRE) || !sp->pcm) {
        memset(out, 0, (size_t)numFrames * 2u * sizeof(float));
        return AAUDIO_CALLBACK_RESULT_STOP;
    }

    size_t n_total = __atomic_load_n(&sp->n_samples, __ATOMIC_ACQUIRE);
    size_t cur = __atomic_load_n(&sp->pos, __ATOMIC_RELAXED);
    if (cur >= n_total) {
        memset(out, 0, (size_t)numFrames * 2u * sizeof(float));
        __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
        return AAUDIO_CALLBACK_RESULT_STOP;
    }

    float g = sp->gain;
    if (sp->stream_sr == SAMPLE_RATE) {
        size_t rem = n_total - cur;
        size_t take = (size_t)numFrames < rem ? (size_t)numFrames : rem;
        for (size_t i = 0; i < take; i++) {
            float s = sp->pcm[cur + i];
            float v = s * g;
            out[i * 2u] = v;
            out[i * 2u + 1u] = v;
        }
        for (size_t i = take; i < (size_t)numFrames; i++) {
            out[i * 2u] = 0.0f;
            out[i * 2u + 1u] = 0.0f;
        }
        cur += take;
        __atomic_store_n(&sp->pos, cur, __ATOMIC_RELEASE);
        if (cur >= n_total) {
            __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
            return AAUDIO_CALLBACK_RESULT_STOP;
        }
    } else {
        size_t out_pos = 0;
        size_t total_out = (size_t)numFrames;
        size_t max_chunk_out = aa_rs_safe_out_chunk(SAMPLE_RATE, sp->stream_sr);
        while (out_pos < total_out && cur < n_total) {
            size_t chunk_out = total_out - out_pos;
            if (chunk_out > max_chunk_out) chunk_out = max_chunk_out;
            size_t rem = n_total - cur;
            float tmp[512];
            size_t consumed = 0;
            size_t got = aa_rs_process(&sp->rs, sp->pcm + cur, rem, tmp, chunk_out, &consumed);
            for (size_t i = 0; i < got; i++) {
                float v = tmp[i] * g;
                out[(out_pos + i) * 2u] = v;
                out[(out_pos + i) * 2u + 1u] = v;
            }
            cur += consumed;
            out_pos += got;
            if (got == 0 && consumed == 0) {
                cur = n_total;
                break;
            }
        }
        for (size_t i = out_pos; i < total_out; i++) {
            out[i * 2u] = 0.0f;
            out[i * 2u + 1u] = 0.0f;
        }
        __atomic_store_n(&sp->pos, cur, __ATOMIC_RELEASE);
        if (cur >= n_total) {
            __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
            return AAUDIO_CALLBACK_RESULT_STOP;
        }
    }
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static void aa_sp_stop_locked(void) {
    __atomic_store_n(&g_sp.playing, 0, __ATOMIC_RELEASE);
    if (g_sp.stream) {
        AAudioStream_requestStop(g_sp.stream);
        AAudioStream_close(g_sp.stream);
        g_sp.stream = NULL;
    }
    free(g_sp.pcm);
    g_sp.pcm = NULL;
    __atomic_store_n(&g_sp.n_samples, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&g_sp.pos, 0u, __ATOMIC_RELEASE);
}

int n3k0_la_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                            float gain, double start_frac) {
    if (!pcm || n_samples == 0 || n_samples > (size_t)(SAMPLE_RATE * 600)) return -1;
    pthread_mutex_lock(&g_sp.lock);
    aa_sp_stop_locked();

    float *copy = (float *)malloc(n_samples * sizeof(float));
    if (!copy) {
        pthread_mutex_unlock(&g_sp.lock);
        return -1;
    }
    memcpy(copy, pcm, n_samples * sizeof(float));
    if (!isfinite(start_frac) || start_frac < 0.0) start_frac = 0.0;
    if (start_frac > 0.999) start_frac = 0.999;
    size_t start_pos = (size_t)(start_frac * (double)n_samples);
    if (start_pos >= n_samples) start_pos = 0;
    /* Pre-sanitize & apply 64-sample click-free fade-in (from start_pos) and fade-out
     * directly on the owned buffer so both 48 kHz and resampled AAudio streams are click-free. */
    for (size_t i = start_pos; i < n_samples; i++) {
        float s = isfinite(copy[i]) ? copy[i] : 0.0f;
        float env = 1.0f;
        size_t from_start = i - start_pos;
        if (from_start < 64u) env *= (float)(from_start + 1u) * (1.0f / 64.0f);
        size_t rem_end = n_samples - i;
        if (rem_end <= 64u) env *= (float)rem_end * (1.0f / 64.0f);
        copy[i] = s * env;
    }

    AAudioStreamBuilder *b = NULL;
    if (AAudio_createStreamBuilder(&b) != AAUDIO_OK || !b) {
        free(copy);
        pthread_mutex_unlock(&g_sp.lock);
        return -1;
    }
    AAudioStreamBuilder_setDirection(b, AAUDIO_DIRECTION_OUTPUT);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setChannelCount(b, 2);
    AAudioStreamBuilder_setSampleRate(b, SAMPLE_RATE);
    AAudioStreamBuilder_setUsage(b, AAUDIO_USAGE_MEDIA);
    AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    int dev_id = parse_device_id(device_name);
    if (dev_id != AAUDIO_UNSPECIFIED) AAudioStreamBuilder_setDeviceId(b, dev_id);
    AAudioStreamBuilder_setDataCallback(b, aa_sp_data_cb, &g_sp);
    AAudioStreamBuilder_setErrorCallback(b, aa_sp_error_cb, &g_sp);

    AAudioStream *st = NULL;
    aaudio_result_t r = AAudioStreamBuilder_openStream(b, &st);
    AAudioStreamBuilder_delete(b);
    if (r != AAUDIO_OK || !st) {
        free(copy);
        pthread_mutex_unlock(&g_sp.lock);
        return -1;
    }

    int32_t sr = AAudioStream_getSampleRate(st);
    if (sr < 8000 || sr > 192000) sr = SAMPLE_RATE;
    g_sp.stream_sr = sr;
    aa_rs_init(&g_sp.rs, SAMPLE_RATE, sr);
    g_sp.pcm = copy;
    __atomic_store_n(&g_sp.n_samples, n_samples, __ATOMIC_RELEASE);
    __atomic_store_n(&g_sp.pos, start_pos, __ATOMIC_RELEASE);
    g_sp.gain = (isfinite(gain) && gain >= 0.0f && gain <= 4.0f) ? gain : 1.0f;
    g_sp.stream = st;
    __atomic_store_n(&g_sp.playing, 1, __ATOMIC_RELEASE);

    if (AAudioStream_requestStart(st) != AAUDIO_OK) {
        aa_sp_stop_locked();
        pthread_mutex_unlock(&g_sp.lock);
        return -1;
    }
    pthread_mutex_unlock(&g_sp.lock);
    return 0;
}

void n3k0_la_sample_stop(void) {
    pthread_mutex_lock(&g_sp.lock);
    aa_sp_stop_locked();
    pthread_mutex_unlock(&g_sp.lock);
}

int n3k0_la_sample_is_playing(void) {
    return __atomic_load_n(&g_sp.playing, __ATOMIC_ACQUIRE);
}

double n3k0_la_sample_progress_frac(void) {
    size_t n = __atomic_load_n(&g_sp.n_samples, __ATOMIC_ACQUIRE);
    if (n == 0) return 0.0;
    size_t p = __atomic_load_n(&g_sp.pos, __ATOMIC_ACQUIRE);
    if (!__atomic_load_n(&g_sp.playing, __ATOMIC_ACQUIRE)) {
        return (p >= n) ? 1.0 : 0.0;
    }
    double f = (double)p / (double)n;
    return f < 0.0 ? 0.0 : (f > 1.0 ? 1.0 : f);
}

/* ------------------------------------------------------------------ */
/* External Bridge Lock-Free Push/Pull (UID 2000 AudioPolicy Bridge)  */
/* ------------------------------------------------------------------ */
void n3k0_android_bridge_push_input(const float *pcm, size_t n_frames, int sample_rate) {
    if (!pcm || n_frames == 0) return;
    if (sample_rate < 8000 || sample_rate > 192000) sample_rate = SAMPLE_RATE;
    __atomic_store_n(&g_last_cap_sr, sample_rate, __ATOMIC_RELAXED);

    __atomic_fetch_add(&g_bridge_inflight, 1, __ATOMIC_SEQ_CST);
    LinuxAudio *la = __atomic_load_n(&g_bridge_la, __ATOMIC_SEQ_CST);
    if (la) {
        __atomic_store_n(&la->cap_sr, sample_rate, __ATOMIC_RELAXED);
        if (sample_rate == SAMPLE_RATE) {
            rt_ring_push(&la->in_ring, pcm, (unsigned)n_frames, 8192u);
        } else {
            if (la->cap_rs.in_sr != sample_rate || la->cap_rs.out_sr != SAMPLE_RATE) {
                aa_rs_init(&la->cap_rs, sample_rate, SAMPLE_RATE);
            }
            float tmp[AA_MAX_TMP_OUT];
            size_t pos = 0;
            while (pos < n_frames) {
                size_t chunk = n_frames - pos;
                if (chunk > 512u) chunk = 512u;
                size_t got = aa_rs_process(&la->cap_rs, pcm + pos, chunk, tmp, AA_MAX_TMP_OUT, NULL);
                if (got > 0) rt_ring_push(&la->in_ring, tmp, (unsigned)got, 8192u);
                pos += chunk;
            }
        }
        if (rt_ring_count(&la->in_ring) >= BLOCK_SIZE) {
            aa_wake_fd(la->wake_fd);
        }
    }
    __atomic_fetch_sub(&g_bridge_inflight, 1, __ATOMIC_RELEASE);
}

size_t n3k0_android_bridge_pop_output(float *dst, size_t n_frames, int target_sample_rate) {
    if (!dst || n_frames == 0) return 0;
    if (target_sample_rate < 8000 || target_sample_rate > 192000) target_sample_rate = SAMPLE_RATE;

    __atomic_fetch_add(&g_bridge_inflight, 1, __ATOMIC_SEQ_CST);
    LinuxAudio *la = __atomic_load_n(&g_bridge_la, __ATOMIC_SEQ_CST);
    if (!la) {
        __atomic_fetch_sub(&g_bridge_inflight, 1, __ATOMIC_RELEASE);
        memset(dst, 0, n_frames * sizeof(float));
        return n_frames;
    }

    if (target_sample_rate == SAMPLE_RATE) {
        double eff_tgt = fmax(la->out_target, (double)n_frames + 128.0);
        rt_ring_pop_play_mono(&la->out_ring, dst, (unsigned)n_frames, 1.0f, eff_tgt, 512u, 1024u);
    } else {
        if (la->out_rs.in_sr != SAMPLE_RATE || la->out_rs.out_sr != target_sample_rate) {
            aa_rs_init(&la->out_rs, SAMPLE_RATE, target_sample_rate);
        }
        size_t got = aa_rs_pull_ring(&la->out_rs, &la->out_ring, 1.0f, la->out_target, dst, n_frames);
        if (got < n_frames) memset(dst + got, 0, (n_frames - got) * sizeof(float));
    }

    __atomic_fetch_sub(&g_bridge_inflight, 1, __ATOMIC_RELEASE);
    return n_frames;
}

void n3k0_android_bridge_set_monitor_allowed(int allowed) {
    __atomic_store_n(&g_mon_allowed, allowed ? 1 : 0, __ATOMIC_RELEASE);
}

int n3k0_android_bridge_get_capture_sr(void) {
    return __atomic_load_n(&g_last_cap_sr, __ATOMIC_RELAXED);
}

void n3k0_android_bridge_set_capture_sr(int sample_rate) {
    if (sample_rate >= 8000 && sample_rate <= 192000) {
        __atomic_store_n(&g_last_cap_sr, sample_rate, __ATOMIC_RELAXED);
    }
}

void n3k0_android_bridge_set_capture_silenced(int silenced) {
    __atomic_store_n(&g_last_cap_silenced, silenced ? 1 : 0, __ATOMIC_RELEASE);
}

int n3k0_android_bridge_is_capture_silenced(void) {
    return __atomic_load_n(&g_last_cap_silenced, __ATOMIC_ACQUIRE);
}

#endif /* __ANDROID__ */

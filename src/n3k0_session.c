/* ------------------------------------------------------------------ */
/* N3K0 Zero-Global Live Audio Session Implementation                 */
/* Encapsulates per-session N3k0Engine, async wet/dry WAV recorders,  */
/* Linux/Windows live audio streams, and stop/wake coordination.      */
/* ------------------------------------------------------------------ */
#ifndef _WIN32
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <unistd.h>
#else
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "n3k0_params.h"
#include "n3k0_log.h"
#include "n3k0_engine_internal.h"
#include "n3k0_session.h"
#ifdef _WIN32
#include "n3k0_win_audio.h"
#elif defined(__ANDROID__)
#include "n3k0_android_audio.h"
#else
#include "n3k0_linux_audio.h"
#endif

#define WAV_RING_CAP 65536
#define WAV_RING_MASK (WAV_RING_CAP - 1)

typedef struct {
    FILE *fp;
    uint32_t data_bytes;
    int bit;              /* 1 = wet, 2 = dry in active_mask */
    int *active_mask_ptr; /* points to owning N3k0Session::wav_active_mask */
    int16_t ring[WAV_RING_CAP];
    uint32_t rpos;        /* atomic consumer index */
    uint32_t wpos;        /* atomic producer index */
    pthread_mutex_t lock;
    pthread_cond_t cv;
    int cv_inited;
    pthread_t th;
    int th_started;
    int stop_th;
} WavRec;

struct N3k0Session {
    char in_dev[256];
    char out_dev[256];
    char mon_dev[256];
    int low_latency;
    int echo_cancel;
    double f0_init;
    double timbre_init;
    double h12_init;
    double conf_init;
    char rvc_voice[1024];
    char rvc_voice2[1024];
    char rvc_vec[1024];
    char rvc_fcpe[1024];
    char rvc_index[1024];
    char meanvc_dir[1024];
    char meanvc_ref[1024];
    char meanvc_ref2[1024];
    char pcnsf_model[1024];
    char seedvc_dir[1024];
    char seedvc_ref[1024];

    N3k0SessEventFn on_event;
    N3k0SessMeterFn on_meter;
    void *user;

    N3k0Engine *eng;

    /* Per-session async wet/dry WAV recorders (zero global state) */
    WavRec wav_wet;
    WavRec wav_dry;
    int wav_active_mask; /* atomic */
    int wav_pushing;     /* atomic Dekker counter */

    /* Stop & wakeup coordination */
    volatile sig_atomic_t running;
    pthread_mutex_t wake_lock;
#ifdef _WIN32
    WinAudioSession *wa;
#else
    LinuxAudio *la;
    int wake_fd; /* atomic async-signal-safe eventfd mirror (-1 when closed) */
#endif
};

static void sess_emit(const N3k0Session *s, int kind, const char *msg) {
    if (s && s->on_event) s->on_event(kind, msg ? msg : "", s->user);
}

#ifdef _WIN32
static void sess_win_warn(const char *msg, void *user) {
    sess_emit((const N3k0Session *)user, N3K0_SESS_WARN, msg);
}
#endif

/* ------------------------------------------------------------------ */
/* Per-session Async WAV Recorder                                     */
/* ------------------------------------------------------------------ */
static void wav_put_u32(unsigned char *p, uint32_t v) {
    p[0] = (unsigned char)(v & 0xFF);
    p[1] = (unsigned char)((v >> 8) & 0xFF);
    p[2] = (unsigned char)((v >> 16) & 0xFF);
    p[3] = (unsigned char)((v >> 24) & 0xFF);
}

static void wav_put_u16(unsigned char *p, uint16_t v) {
    p[0] = (unsigned char)(v & 0xFF);
    p[1] = (unsigned char)((v >> 8) & 0xFF);
}

static void wav_write_header(FILE *fp, uint32_t data_bytes) {
    unsigned char hdr[44];
    memset(hdr, 0, sizeof(hdr));
    memcpy(hdr, "RIFF", 4);
    wav_put_u32(hdr + 4, 36 + data_bytes);
    memcpy(hdr + 8, "WAVEfmt ", 8);
    wav_put_u32(hdr + 16, 16);
    wav_put_u16(hdr + 20, 1); /* PCM */
    wav_put_u16(hdr + 22, 1); /* mono */
    wav_put_u32(hdr + 24, SAMPLE_RATE);
    wav_put_u32(hdr + 28, SAMPLE_RATE * 2);
    wav_put_u16(hdr + 32, 2);
    wav_put_u16(hdr + 34, 16);
    memcpy(hdr + 36, "data", 4);
    wav_put_u32(hdr + 40, data_bytes);
    fwrite(hdr, 1, sizeof(hdr), fp);
}

static int wav_drain_locked(WavRec *w) {
    /* Largest even byte count fitting 32-bit RIFF size field (36 + data_bytes <= UINT32_MAX) */
    const uint64_t max_bytes = (uint64_t)(UINT32_MAX - 37u);
    int16_t chunk[2048];
    for (;;) {
        uint32_t r = __atomic_load_n(&w->rpos, __ATOMIC_RELAXED);
        uint32_t wp = __atomic_load_n(&w->wpos, __ATOMIC_ACQUIRE);
        uint32_t avail = wp - r;
        if (avail == 0 || !w->fp) break;
        if (avail > 2048) avail = 2048;
        for (uint32_t i = 0; i < avail; i++) chunk[i] = w->ring[(r + i) & WAV_RING_MASK];
        __atomic_store_n(&w->rpos, r + avail, __ATOMIC_RELEASE);

        uint64_t rem_bytes = ((uint64_t)w->data_bytes < max_bytes) ? (max_bytes - (uint64_t)w->data_bytes) : 0u;
        uint32_t max_samp = (uint32_t)(rem_bytes / sizeof(int16_t));
        uint32_t to_write = avail < max_samp ? avail : max_samp;
        int hit_cap = (to_write < avail) || ((uint64_t)w->data_bytes + (uint64_t)to_write * sizeof(int16_t) >= max_bytes);

        size_t wr = to_write > 0u ? fwrite(chunk, sizeof(int16_t), to_write, w->fp) : 0u;
        w->data_bytes += (uint32_t)(wr * sizeof(int16_t));
        int io_err = (wr < to_write) || ferror(w->fp);
        if (io_err || hit_cap) {
            FILE *ffp = w->fp;
            uint32_t fbytes = w->data_bytes;
            w->fp = NULL;
            w->data_bytes = 0;
            __atomic_fetch_and(w->active_mask_ptr, ~w->bit, __ATOMIC_RELEASE);
            clearerr(ffp);
            fseek(ffp, 0, SEEK_SET);
            wav_write_header(ffp, fbytes);
            fclose(ffp);
            return io_err ? 1 : 2;
        }
    }
    return 0;
}

static void wav_log_drain_rc(int rc) {
    if ((rc & 1) != 0) n3k0_logf(N3K0_LOG_WARN, "recording write failed (disk full?)");
    if ((rc & 2) != 0) n3k0_logf(N3K0_LOG_WARN, "recording reached 4 GiB WAV limit and finalized cleanly");
}

static void *wav_writer_thread(void *arg) {
    WavRec *w = (WavRec *)arg;
    pthread_mutex_lock(&w->lock);
    while (!w->stop_th) {
        if (!w->fp) {
            pthread_cond_wait(&w->cv, &w->lock);
            continue;
        }
        int dr = wav_drain_locked(w);
        if (dr != 0) {
            pthread_mutex_unlock(&w->lock);
            wav_log_drain_rc(dr);
            pthread_mutex_lock(&w->lock);
            continue;
        }
        if (w->stop_th || !w->fp) continue;
        struct timespec ts;
#if !defined(_WIN32) && !defined(__APPLE__)
        clock_gettime(CLOCK_MONOTONIC, &ts);
#else
        clock_gettime(CLOCK_REALTIME, &ts);
#endif
        ts.tv_nsec += 20000000L;
        if (ts.tv_nsec >= 1000000000L) { ts.tv_sec++; ts.tv_nsec -= 1000000000L; }
        pthread_cond_timedwait(&w->cv, &w->lock, &ts);
    }
    int final_err = wav_drain_locked(w);
    pthread_mutex_unlock(&w->lock);
    wav_log_drain_rc(final_err);
    return NULL;
}

static void wav_init(WavRec *w, int bit, int *active_mask_ptr) {
    memset(w, 0, sizeof(*w));
    w->bit = bit;
    w->active_mask_ptr = active_mask_ptr;
    pthread_mutex_init(&w->lock, NULL);
#if !defined(_WIN32) && !defined(__APPLE__)
    pthread_condattr_t ca;
    if (pthread_condattr_init(&ca) == 0) {
        pthread_condattr_setclock(&ca, CLOCK_MONOTONIC);
        pthread_cond_init(&w->cv, &ca);
        pthread_condattr_destroy(&ca);
    } else {
        pthread_cond_init(&w->cv, NULL);
    }
#else
    pthread_cond_init(&w->cv, NULL);
#endif
    w->cv_inited = 1;
}

static int wav_ensure_thread_locked(WavRec *w) {
    if (!w->th_started) {
        w->stop_th = 0;
        if (pthread_create(&w->th, NULL, wav_writer_thread, w) != 0) {
            return -1;
        }
        w->th_started = 1;
    }
    return 0;
}

static void wav_wait_push_idle(N3k0Session *s) {
    while (__atomic_load_n(&s->wav_pushing, __ATOMIC_SEQ_CST) != 0) {
#ifdef _WIN32
        Sleep(1);
#else
        usleep(50);
#endif
    }
}

static void wav_stop_one(N3k0Session *s, WavRec *w) {
    FILE *fp = NULL;
    uint32_t bytes = 0;
    pthread_mutex_lock(&w->lock);
    __atomic_fetch_and(&s->wav_active_mask, ~w->bit, __ATOMIC_SEQ_CST);
    wav_wait_push_idle(s);
    int werr = wav_drain_locked(w);
    fp = w->fp;
    bytes = w->data_bytes;
    w->fp = NULL;
    w->data_bytes = 0;
    __atomic_store_n(&w->rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&w->wpos, 0u, __ATOMIC_RELEASE);
    pthread_cond_signal(&w->cv);
    pthread_mutex_unlock(&w->lock);
    wav_log_drain_rc(werr);
    if (fp) {
        fseek(fp, 0, SEEK_SET);
        wav_write_header(fp, bytes);
        fclose(fp);
    }
}

static void wav_start_one(N3k0Session *s, WavRec *w, const char *path) {
    wav_stop_one(s, w);
    if (!path || !path[0]) return;
    FILE *fp = n3k0_fopen_utf8(path, "wb");
    if (!fp) {
        n3k0_logf(N3K0_LOG_WARN, "cannot open recording file: %s", path);
        return;
    }
    wav_write_header(fp, 0);
    pthread_mutex_lock(&w->lock);
    __atomic_fetch_and(&s->wav_active_mask, ~w->bit, __ATOMIC_SEQ_CST);
    wav_wait_push_idle(s);
    FILE *old = w->fp;
    uint32_t old_bytes = w->data_bytes;
    w->fp = fp;
    w->data_bytes = 0;
    __atomic_store_n(&w->rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&w->wpos, 0u, __ATOMIC_RELEASE);
    int th_ok = (wav_ensure_thread_locked(w) == 0);
    FILE *failed_fp = NULL;
    if (th_ok) {
        __atomic_fetch_or(&s->wav_active_mask, w->bit, __ATOMIC_RELEASE);
        pthread_cond_signal(&w->cv);
    } else {
        failed_fp = w->fp;
        w->fp = NULL;
    }
    pthread_mutex_unlock(&w->lock);
    if (failed_fp) {
        fclose(failed_fp);
        n3k0_logf(N3K0_LOG_WARN, "recording writer thread creation failed for %s", path);
    }
    if (old) {
        fseek(old, 0, SEEK_SET);
        wav_write_header(old, old_bytes);
        fclose(old);
    }
}

static void wav_stop_all(N3k0Session *s) {
    pthread_mutex_lock(&s->wav_wet.lock);
    pthread_mutex_lock(&s->wav_dry.lock);
    __atomic_store_n(&s->wav_active_mask, 0, __ATOMIC_SEQ_CST);
    wav_wait_push_idle(s);
    int werr = wav_drain_locked(&s->wav_wet) | wav_drain_locked(&s->wav_dry);
    FILE *fp_w = s->wav_wet.fp;
    uint32_t bytes_w = s->wav_wet.data_bytes;
    s->wav_wet.fp = NULL;
    s->wav_wet.data_bytes = 0;
    __atomic_store_n(&s->wav_wet.rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&s->wav_wet.wpos, 0u, __ATOMIC_RELEASE);
    FILE *fp_d = s->wav_dry.fp;
    uint32_t bytes_d = s->wav_dry.data_bytes;
    s->wav_dry.fp = NULL;
    s->wav_dry.data_bytes = 0;
    __atomic_store_n(&s->wav_dry.rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&s->wav_dry.wpos, 0u, __ATOMIC_RELEASE);
    pthread_cond_signal(&s->wav_dry.cv);
    pthread_cond_signal(&s->wav_wet.cv);
    pthread_mutex_unlock(&s->wav_dry.lock);
    pthread_mutex_unlock(&s->wav_wet.lock);
    wav_log_drain_rc(werr);
    if (fp_w) {
        fseek(fp_w, 0, SEEK_SET);
        wav_write_header(fp_w, bytes_w);
        fclose(fp_w);
    }
    if (fp_d) {
        fseek(fp_d, 0, SEEK_SET);
        wav_write_header(fp_d, bytes_d);
        fclose(fp_d);
    }
}

static void wav_shutdown_and_destroy(N3k0Session *s) {
    wav_stop_all(s);
    WavRec *recs[2] = {&s->wav_wet, &s->wav_dry};
    for (int i = 0; i < 2; i++) {
        pthread_mutex_lock(&recs[i]->lock);
        int started = recs[i]->th_started;
        pthread_t th = recs[i]->th;
        recs[i]->stop_th = 1;
        recs[i]->th_started = 0;
        pthread_cond_signal(&recs[i]->cv);
        pthread_mutex_unlock(&recs[i]->lock);
        if (started) pthread_join(th, NULL);
        if (recs[i]->cv_inited) pthread_cond_destroy(&recs[i]->cv);
        pthread_mutex_destroy(&recs[i]->lock);
    }
}

static void wav_push_ring(WavRec *w, const float *mono, int n) {
    if (n > BLOCK_SIZE) n = BLOCK_SIZE;
    uint32_t r = __atomic_load_n(&w->rpos, __ATOMIC_ACQUIRE);
    uint32_t wp = __atomic_load_n(&w->wpos, __ATOMIC_RELAXED);
    uint32_t space = WAV_RING_CAP - (wp - r);
    if (space >= (uint32_t)n) {
        for (int i = 0; i < n; i++) {
            float v = mono[i];
            if (!isfinite(v)) v = 0.0f;
            else if (v > 1.0f) v = 1.0f;
            else if (v < -1.0f) v = -1.0f;
            w->ring[(wp + (uint32_t)i) & WAV_RING_MASK] = (int16_t)(v * 32767.0f);
        }
        __atomic_store_n(&w->wpos, wp + (uint32_t)n, __ATOMIC_RELEASE);
    }
}

static void wav_write_pair(N3k0Session *s, const float *wet, const float *dry, int n) {
    if (!__atomic_load_n(&s->wav_active_mask, __ATOMIC_RELAXED) || n <= 0) return;
    __atomic_fetch_add(&s->wav_pushing, 1, __ATOMIC_SEQ_CST);
    int mask = __atomic_load_n(&s->wav_active_mask, __ATOMIC_SEQ_CST);
    if (mask & 1) wav_push_ring(&s->wav_wet, wet, n);
    if (mask & 2) wav_push_ring(&s->wav_dry, dry, n);
    __atomic_fetch_sub(&s->wav_pushing, 1, __ATOMIC_RELEASE);
}

/* ------------------------------------------------------------------ */
/* Session Lifecycle & Control API                                    */
/* ------------------------------------------------------------------ */
N3k0Session *n3k0_session_create(const N3k0SessionConfig *cfg) {
    if (!cfg || !cfg->in_dev || !cfg->in_dev[0] || !cfg->out_dev || !cfg->out_dev[0]) return NULL;
    N3k0Session *s = (N3k0Session *)calloc(1, sizeof(N3k0Session));
    if (!s) return NULL;
    snprintf(s->in_dev, sizeof(s->in_dev), "%s", cfg->in_dev);
    snprintf(s->out_dev, sizeof(s->out_dev), "%s", cfg->out_dev);
    if (cfg->mon_dev && cfg->mon_dev[0]) snprintf(s->mon_dev, sizeof(s->mon_dev), "%s", cfg->mon_dev);
    s->low_latency = cfg->low_latency ? 1 : 0;
    s->echo_cancel = cfg->echo_cancel ? 1 : 0;
    s->f0_init = cfg->f0_init;
    s->timbre_init = cfg->timbre_init;
    s->h12_init = cfg->h12_init;
    s->conf_init = cfg->conf_init;
    if (cfg->rvc_voice) snprintf(s->rvc_voice, sizeof(s->rvc_voice), "%s", cfg->rvc_voice);
    if (cfg->rvc_voice2) snprintf(s->rvc_voice2, sizeof(s->rvc_voice2), "%s", cfg->rvc_voice2);
    if (cfg->rvc_vec) snprintf(s->rvc_vec, sizeof(s->rvc_vec), "%s", cfg->rvc_vec);
    if (cfg->rvc_fcpe) snprintf(s->rvc_fcpe, sizeof(s->rvc_fcpe), "%s", cfg->rvc_fcpe);
    if (cfg->rvc_index) snprintf(s->rvc_index, sizeof(s->rvc_index), "%s", cfg->rvc_index);
    if (cfg->meanvc_dir) snprintf(s->meanvc_dir, sizeof(s->meanvc_dir), "%s", cfg->meanvc_dir);
    if (cfg->meanvc_ref) snprintf(s->meanvc_ref, sizeof(s->meanvc_ref), "%s", cfg->meanvc_ref);
    if (cfg->meanvc_ref2) snprintf(s->meanvc_ref2, sizeof(s->meanvc_ref2), "%s", cfg->meanvc_ref2);
    if (cfg->pcnsf_model) snprintf(s->pcnsf_model, sizeof(s->pcnsf_model), "%s", cfg->pcnsf_model);
    if (cfg->seedvc_dir) snprintf(s->seedvc_dir, sizeof(s->seedvc_dir), "%s", cfg->seedvc_dir);
    if (cfg->seedvc_ref) snprintf(s->seedvc_ref, sizeof(s->seedvc_ref), "%s", cfg->seedvc_ref);
    s->on_event = cfg->on_event;
    s->on_meter = cfg->on_meter;
    s->user = cfg->user;

    pthread_mutex_init(&s->wake_lock, NULL);
#ifndef _WIN32
    s->wake_fd = -1;
#endif
    wav_init(&s->wav_wet, 1, &s->wav_active_mask);
    wav_init(&s->wav_dry, 2, &s->wav_active_mask);

    N3k0EngineInitOpts eopts;
    memset(&eopts, 0, sizeof(eopts));
    eopts.initial_params = cfg->initial_params;
    eopts.low_latency = s->low_latency;
    eopts.is_offline = 0;
    eopts.f0_init = s->f0_init;
    eopts.timbre_init = s->timbre_init;
    eopts.h12_init = s->h12_init;
    eopts.conf_init = s->conf_init;
    eopts.rvc_voice = s->rvc_voice[0] ? s->rvc_voice : NULL;
    eopts.rvc_voice2 = s->rvc_voice2[0] ? s->rvc_voice2 : NULL;
    eopts.rvc_vec = s->rvc_vec[0] ? s->rvc_vec : NULL;
    eopts.rvc_fcpe = s->rvc_fcpe[0] ? s->rvc_fcpe : NULL;
    eopts.rvc_index = s->rvc_index[0] ? s->rvc_index : NULL;
    eopts.meanvc_dir = s->meanvc_dir[0] ? s->meanvc_dir : NULL;
    eopts.meanvc_ref = s->meanvc_ref[0] ? s->meanvc_ref : NULL;
    eopts.meanvc_ref2 = s->meanvc_ref2[0] ? s->meanvc_ref2 : NULL;
    eopts.pcnsf_model = s->pcnsf_model[0] ? s->pcnsf_model : NULL;
    eopts.load_pcnsf = cfg->initial_params.pcnsf_enable ? 1 : 0;
    eopts.seedvc_dir = s->seedvc_dir[0] ? s->seedvc_dir : NULL;
    eopts.seedvc_ref = s->seedvc_ref[0] ? s->seedvc_ref : NULL;

    s->eng = n3k0_engine_create(&eopts);
    if (!s->eng) {
        wav_shutdown_and_destroy(s);
        pthread_mutex_destroy(&s->wake_lock);
        free(s);
        return NULL;
    }
    __atomic_store_n(&s->running, 1, __ATOMIC_RELEASE);
    return s;
}

void n3k0_session_request_stop(N3k0Session *s) {
    if (!s) return;
    __atomic_store_n(&s->running, 0, __ATOMIC_RELEASE);
    pthread_mutex_lock(&s->wake_lock);
#ifdef _WIN32
    WinAudioSession *wa = __atomic_load_n(&s->wa, __ATOMIC_ACQUIRE);
    if (wa) n3k0_win_audio_wake(wa);
#else
    LinuxAudio *la = __atomic_load_n(&s->la, __ATOMIC_ACQUIRE);
    if (la) n3k0_la_wake(la);
#endif
    pthread_mutex_unlock(&s->wake_lock);
}

void n3k0_session_signal_stop(N3k0Session *s) {
    if (!s) return;
    int saved_errno = errno;
    __atomic_store_n(&s->running, 0, __ATOMIC_RELAXED);
#ifndef _WIN32
    int fd = __atomic_load_n(&s->wake_fd, __ATOMIC_RELAXED);
    if (fd >= 0) {
        uint64_t one = 1u;
        ssize_t r = write(fd, &one, sizeof(one));
        (void)r;
    }
#endif
    errno = saved_errno;
}

int n3k0_session_is_running(const N3k0Session *s) {
    return s ? (__atomic_load_n(&s->running, __ATOMIC_ACQUIRE) != 0) : 0;
}

int n3k0_session_set_param_id(N3k0Session *s, int param_id, double val) {
    return (s && s->eng) ? n3k0_engine_set_param_id(s->eng, param_id, val) : 0;
}

int n3k0_session_set_param_key(N3k0Session *s, const char *key, double val) {
    return (s && s->eng) ? n3k0_engine_set_param_key(s->eng, key, val) : 0;
}

int n3k0_session_set_params_id_batch(N3k0Session *s, const N3k0ParamKv *items, int count) {
    return (s && s->eng) ? n3k0_engine_set_params_id_batch(s->eng, items, count) : 0;
}

void n3k0_session_relearn(N3k0Session *s) {
    if (s && s->eng) n3k0_engine_relearn(s->eng);
}

void n3k0_session_record_start_pair(N3k0Session *s, const char *wet_path, const char *dry_path) {
    if (!s) return;
    wav_stop_all(s);
    FILE *fp_w = (wet_path && wet_path[0]) ? n3k0_fopen_utf8(wet_path, "wb") : NULL;
    FILE *fp_d = (dry_path && dry_path[0]) ? n3k0_fopen_utf8(dry_path, "wb") : NULL;
    if (wet_path && wet_path[0] && !fp_w) {
        n3k0_logf(N3K0_LOG_WARN, "cannot open recording file: %s", wet_path);
    }
    if (dry_path && dry_path[0] && !fp_d) {
        n3k0_logf(N3K0_LOG_WARN, "cannot open dry recording file: %s", dry_path);
    }
    if (fp_w) wav_write_header(fp_w, 0);
    if (fp_d) wav_write_header(fp_d, 0);

    int mask = 0;
    pthread_mutex_lock(&s->wav_wet.lock);
    pthread_mutex_lock(&s->wav_dry.lock);
    __atomic_store_n(&s->wav_active_mask, 0, __ATOMIC_SEQ_CST);
    wav_wait_push_idle(s);
    FILE *old_w = s->wav_wet.fp;
    uint32_t old_wb = s->wav_wet.data_bytes;
    FILE *old_d = s->wav_dry.fp;
    uint32_t old_db = s->wav_dry.data_bytes;
    s->wav_wet.fp = NULL;
    s->wav_wet.data_bytes = 0;
    s->wav_dry.fp = NULL;
    s->wav_dry.data_bytes = 0;
    FILE *fail_w = NULL, *fail_d = NULL;
    if (fp_w) {
        s->wav_wet.fp = fp_w;
        s->wav_wet.data_bytes = 0;
        __atomic_store_n(&s->wav_wet.rpos, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&s->wav_wet.wpos, 0u, __ATOMIC_RELEASE);
        if (wav_ensure_thread_locked(&s->wav_wet) == 0) {
            mask |= s->wav_wet.bit;
        } else {
            fail_w = s->wav_wet.fp;
            s->wav_wet.fp = NULL;
        }
    }
    if (fp_d) {
        s->wav_dry.fp = fp_d;
        s->wav_dry.data_bytes = 0;
        __atomic_store_n(&s->wav_dry.rpos, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&s->wav_dry.wpos, 0u, __ATOMIC_RELEASE);
        if (wav_ensure_thread_locked(&s->wav_dry) == 0) {
            mask |= s->wav_dry.bit;
        } else {
            fail_d = s->wav_dry.fp;
            s->wav_dry.fp = NULL;
        }
    }
    __atomic_store_n(&s->wav_active_mask, mask, __ATOMIC_RELEASE);
    if (s->wav_wet.fp) pthread_cond_signal(&s->wav_wet.cv);
    if (s->wav_dry.fp) pthread_cond_signal(&s->wav_dry.cv);
    pthread_mutex_unlock(&s->wav_dry.lock);
    pthread_mutex_unlock(&s->wav_wet.lock);
    if (fail_w) {
        fclose(fail_w);
        n3k0_logf(N3K0_LOG_WARN, "wet recording writer thread creation failed");
    }
    if (fail_d) {
        fclose(fail_d);
        n3k0_logf(N3K0_LOG_WARN, "dry recording writer thread creation failed");
    }
    if (old_w) {
        fseek(old_w, 0, SEEK_SET);
        wav_write_header(old_w, old_wb);
        fclose(old_w);
    }
    if (old_d) {
        fseek(old_d, 0, SEEK_SET);
        wav_write_header(old_d, old_db);
        fclose(old_d);
    }
}

void n3k0_session_record_start_wet(N3k0Session *s, const char *wet_path) {
    if (s) wav_start_one(s, &s->wav_wet, wet_path);
}

void n3k0_session_record_start_dry(N3k0Session *s, const char *dry_path) {
    if (s) wav_start_one(s, &s->wav_dry, dry_path);
}

void n3k0_session_record_stop(N3k0Session *s) {
    if (s) wav_stop_all(s);
}

void n3k0_session_rvc_load(N3k0Session *s, const char *voice, const char *voice2,
                           const char *vec, const char *fcpe, const char *idx_path) {
    if (s && s->eng) n3k0_engine_rvc_load_async(s->eng, voice, voice2, vec, fcpe, idx_path);
}

void n3k0_session_rvc_unload(N3k0Session *s) {
    if (s && s->eng) n3k0_engine_rvc_unload_async(s->eng);
}

void n3k0_session_meanvc_load(N3k0Session *s, const char *dir, const char *ref1,
                              const char *ref2, int preset) {
    if (s && s->eng) n3k0_engine_mvc_load_async(s->eng, dir, ref1, ref2, preset);
}

void n3k0_session_meanvc_unload(N3k0Session *s) {
    if (s && s->eng) n3k0_engine_mvc_unload_async(s->eng);
}

void n3k0_session_pcnsf_load(N3k0Session *s, const char *model_path) {
    if (s && s->eng) n3k0_engine_pcnsf_load_async(s->eng, model_path);
}

void n3k0_session_pcnsf_unload(N3k0Session *s) {
    if (s && s->eng) n3k0_engine_pcnsf_unload_async(s->eng);
}

void n3k0_session_seedvc_load(N3k0Session *s, const char *dir, const char *ref_path) {
    if (s && s->eng) n3k0_engine_svc_load_async(s->eng, dir, ref_path);
}

void n3k0_session_seedvc_unload(N3k0Session *s) {
    if (s && s->eng) n3k0_engine_svc_unload_async(s->eng);
}

int n3k0_session_run(N3k0Session *s) {
    if (!s || !s->eng) return 1;
    const char *in_dev = s->in_dev;
    const char *out_dev = s->out_dev;
    const char *mon_dev = s->mon_dev[0] ? s->mon_dev : NULL;
    int rc = 0;

    if (mon_dev && !strcmp(mon_dev, out_dev)) {
        sess_emit(s, N3K0_SESS_WARN,
                  "ignoring monitor device matching virtual output (would double audio)");
        mon_dev = NULL;
    }

#ifdef _WIN32
    if (!__atomic_load_n(&s->running, __ATOMIC_ACQUIRE)) return 0;
    int open_rc = 0;
    char err_msg[640] = {0};
    WinAudioSession *wa = n3k0_win_audio_open(in_dev, out_dev, mon_dev, s->low_latency,
                                              s->echo_cancel, sess_win_warn, s, &open_rc,
                                              err_msg, sizeof(err_msg));
    if (!wa) {
        sess_emit(s, N3K0_SESS_ERROR, err_msg[0] ? err_msg : "failed to initialize WASAPI audio");
        return open_rc != 0 ? open_rc : 1;
    }
    pthread_mutex_lock(&s->wake_lock);
    __atomic_store_n(&s->wa, wa, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&s->wake_lock);

    int has_aec = n3k0_win_audio_has_aec(wa);
    n3k0_engine_set_extra_lat_ms(s->eng, has_aec ? 10.0 : 0.0);
    double lat_ms = n3k0_engine_estimate_ready_lat_ms(
        s->eng, (double)((s->low_latency ? 2 : 3) * BLOCK_SIZE));
    {
        char ready_msg[128];
        snprintf(ready_msg, sizeof(ready_msg), "latency_ms=%.0f mode=%s aec=%d backend=wasapi",
                 lat_ms, s->low_latency ? "short" : "standard", has_aec);
        sess_emit(s, N3K0_SESS_READY, ready_msg);
    }

    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    while (__atomic_load_n(&s->running, __ATOMIC_ACQUIRE)) {
        int aec_lost = 0;
        int wrc = n3k0_win_audio_wait_block(wa, in, n3k0_engine_can_drop_silence(s->eng),
                                            &s->running, sess_win_warn, s, &aec_lost);
        if (aec_lost) n3k0_engine_set_extra_lat_ms(s->eng, 0.0);
        if (wrc != 0) {
            if (wrc < 0 && __atomic_load_n(&s->running, __ATOMIC_ACQUIRE)) {
                sess_emit(s, N3K0_SESS_ERROR,
                          wrc == -5 ? "microphone disconnected or read failed"
                                    : "virtual output disconnected or write failed");
                rc = -wrc;
            }
            break;
        }
        n3k0_engine_process(s->eng, in, out);
        int mon_on = n3k0_engine_rt_mon_enable(s->eng);
        float mon_gain = n3k0_engine_rt_mon_gain(s->eng);
        n3k0_win_audio_push_out(wa, out, mon_on, mon_gain);
        n3k0_engine_set_io_stats(s->eng, n3k0_win_audio_io_lat_samples(wa), n3k0_win_audio_xruns(wa));
        wav_write_pair(s, out, n3k0_engine_dry_aligned(s->eng), BLOCK_SIZE);
        if (s->on_meter) s->on_meter(s->eng, s->user);
    }

    wav_stop_all(s);
    pthread_mutex_lock(&s->wake_lock);
    __atomic_store_n(&s->wa, NULL, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&s->wake_lock);
    n3k0_win_audio_close(wa);
    return rc;
#else
    if (!strcmp(in_dev, "N3K0_VoiceChanger_Mic") || !strcmp(in_dev, "N3K0_VoiceChanger_Sink") ||
        !strcmp(in_dev, "N3K0_VoiceChanger_Sink.monitor") || !strcmp(in_dev, out_dev)) {
        sess_emit(s, N3K0_SESS_ERROR,
                  "refusing to capture own virtual device (would cause feedback loop)");
        return 2;
    }
    {
        char out_mon[560];
        snprintf(out_mon, sizeof(out_mon), "%.500s.monitor", out_dev);
        if (!strcmp(in_dev, out_mon)) {
            sess_emit(s, N3K0_SESS_ERROR,
                      "refusing to capture own virtual device (would cause feedback loop)");
            return 2;
        }
        char vp[64];
        n3k0_la_sanitize_virtual_prefix(vp, sizeof(vp));
        if (vp[0]) {
            char v_mic[128], v_sink[128], v_mon[140];
            snprintf(v_mic, sizeof(v_mic), "%s_Mic", vp);
            snprintf(v_sink, sizeof(v_sink), "%s_Sink", vp);
            snprintf(v_mon, sizeof(v_mon), "%s_Sink.monitor", vp);
            if (!strcmp(in_dev, v_mic) || !strcmp(in_dev, v_sink) || !strcmp(in_dev, v_mon)) {
                sess_emit(s, N3K0_SESS_ERROR,
                          "refusing to capture own virtual device (would cause feedback loop)");
                return 2;
            }
            if (mon_dev && (!strcmp(mon_dev, v_sink) || !strcmp(mon_dev, "N3K0_VoiceChanger_Sink"))) {
                sess_emit(s, N3K0_SESS_WARN, "ignoring monitor device targeting virtual sink");
                mon_dev = NULL;
            }
        } else if (mon_dev && !strcmp(mon_dev, "N3K0_VoiceChanger_Sink")) {
            sess_emit(s, N3K0_SESS_WARN, "ignoring monitor device targeting virtual sink");
            mon_dev = NULL;
        }
    }

    if (!__atomic_load_n(&s->running, __ATOMIC_ACQUIRE)) return 0;

    int la_rc = 0;
    char err_msg[512] = {0};
    LinuxAudio *la = n3k0_la_open(in_dev, out_dev, mon_dev, s->low_latency, s->echo_cancel,
                                  &la_rc, err_msg, sizeof(err_msg));
    if (!la) {
        sess_emit(s, N3K0_SESS_ERROR, err_msg[0] ? err_msg : "could not open PipeWire/PulseAudio streams");
        return la_rc != 0 ? la_rc : 1;
    }
    pthread_mutex_lock(&s->wake_lock);
    __atomic_store_n(&s->la, la, __ATOMIC_RELEASE);
    __atomic_store_n(&s->wake_fd, n3k0_la_wake_fd(la), __ATOMIC_RELEASE);
    pthread_mutex_unlock(&s->wake_lock);

    if (s->echo_cancel) n3k0_engine_set_extra_lat_ms(s->eng, 10.0);
    double io_lat = n3k0_la_io_lat_samples(la);
    n3k0_engine_set_io_stats(s->eng, io_lat, 0u);
    double lat_ms = n3k0_engine_estimate_ready_lat_ms(s->eng, io_lat);
    {
        char ready_msg[160];
        snprintf(ready_msg, sizeof(ready_msg), "latency_ms=%.0f mode=%s backend=%s",
                 lat_ms, s->low_latency ? "short" : "standard",
#ifdef __ANDROID__
                 n3k0_la_is_pipewire(la) ? "android-bridge" : "aaudio"
#else
                 n3k0_la_is_pipewire(la) ? "pipewire" : "pulse-async"
#endif
        );
        sess_emit(s, N3K0_SESS_READY, ready_msg);
    }

    n3k0_la_boost_dsp_thread();

    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    while (__atomic_load_n(&s->running, __ATOMIC_ACQUIRE)) {
        int wrc = n3k0_la_wait_block(la, in, n3k0_engine_can_drop_silence(s->eng), &s->running);
        if (wrc != 0) {
            if (wrc < 0 && __atomic_load_n(&s->running, __ATOMIC_ACQUIRE)) {
                sess_emit(s, N3K0_SESS_ERROR,
                          wrc == -5 ? "microphone disconnected or read failed"
                                    : "virtual output disconnected or write failed");
                rc = -wrc;
            }
            break;
        }
        n3k0_engine_process(s->eng, in, out);
        int mon_on = n3k0_engine_rt_mon_enable(s->eng);
        float mon_gain = n3k0_engine_rt_mon_gain(s->eng);
        n3k0_la_push_out(la, out, mon_on, mon_gain);
        n3k0_engine_set_io_stats(s->eng, n3k0_la_io_lat_samples(la), n3k0_la_xruns(la));
        wav_write_pair(s, out, n3k0_engine_dry_aligned(s->eng), BLOCK_SIZE);
        if (s->on_meter) s->on_meter(s->eng, s->user);
    }

    wav_stop_all(s);
    pthread_mutex_lock(&s->wake_lock);
    __atomic_store_n(&s->wake_fd, -1, __ATOMIC_RELEASE);
    __atomic_store_n(&s->la, NULL, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&s->wake_lock);
    n3k0_la_close(la);
    return rc;
#endif
}

void n3k0_session_destroy(N3k0Session *s) {
    if (!s) return;
    wav_shutdown_and_destroy(s);
    if (s->eng) {
        n3k0_engine_destroy(s->eng);
        s->eng = NULL;
    }
    pthread_mutex_destroy(&s->wake_lock);
    free(s);
}

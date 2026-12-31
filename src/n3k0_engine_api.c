/* ------------------------------------------------------------------ */
/* N3K0 In-Process Engine Host API Implementation (Modular C11)       */
/* Thin C ABI facade over N3k0Session, N3k0Engine, platform audio     */
/* enumeration/graph control, sample playback, and parallel offline   */
/* DSP processing — zero unity #include and zero session globals!     */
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

#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "n3k0_params.h"
#include "n3k0_log.h"
#include "n3k0_neural.h"
#include "n3k0_engine_internal.h"
#include "n3k0_session.h"
#include "n3k0_engine_api.h"
#ifdef _WIN32
#include "n3k0_win_audio.h"
#elif defined(__ANDROID__)
#include "n3k0_android_audio.h"
#else
#include "n3k0_linux_audio.h"
#endif

#define N3K0_TEL_WORDS ((sizeof(N3k0FullTelemetry) + 3u) / 4u)

struct N3k0Host {
    N3k0Session *sess;

    N3k0EventCb cb;
    void *user;
    pthread_mutex_t cb_lock;
    int cb_inflight; /* atomic: callbacks currently executing outside cb_lock */
    int refcount;    /* atomic: owner + live thread + active host_emit frames */
    int stop_called; /* atomic: ensures n3k0_host_stop() releases owner ref once */

    pthread_t th;
    int th_started;
    int alive; /* atomic */

    /* True wait-free C11 seqlock (zero mutex locks on the RT DSP audio thread) */
    uint64_t tel_seq; /* atomic: odd = write in progress, even = coherent snapshot */
    uint64_t pub_counter;
    uint32_t tel_words[N3K0_TEL_WORDS];
};

static pthread_mutex_t g_host_lifecycle_lock = PTHREAD_MUTEX_INITIALIZER;
static int g_host_active = 0;
static _Thread_local int g_host_cb_depth = 0;

static void host_final_destroy(N3k0Host *h) {
    if (!h) return;
    if (h->sess) {
        n3k0_session_destroy(h->sess);
        h->sess = NULL;
    }
    pthread_mutex_destroy(&h->cb_lock);
    free(h);
    pthread_mutex_lock(&g_host_lifecycle_lock);
    g_host_active = 0;
    pthread_mutex_unlock(&g_host_lifecycle_lock);
}

static inline void host_unref(N3k0Host *h) {
    if (!h) return;
    if (__atomic_sub_fetch(&h->refcount, 1, __ATOMIC_ACQ_REL) == 0) {
        host_final_destroy(h);
    }
}

static void host_emit(N3k0Host *h, int kind, const char *msg) {
    if (!h) return;
    pthread_mutex_lock(&h->cb_lock);
    N3k0EventCb cb = h->cb;
    void *user = h->user;
    if (cb) {
        __atomic_fetch_add(&h->refcount, 1, __ATOMIC_ACQ_REL);
        __atomic_fetch_add(&h->cb_inflight, 1, __ATOMIC_SEQ_CST);
    }
    pthread_mutex_unlock(&h->cb_lock);
    if (cb) {
        g_host_cb_depth++;
        cb(kind, msg ? msg : "", user);
        g_host_cb_depth--;
        __atomic_fetch_sub(&h->cb_inflight, 1, __ATOMIC_RELEASE);
        host_unref(h);
    }
}

static void host_sess_event(int kind, const char *msg, void *user) {
    host_emit((N3k0Host *)user, kind, msg);
}

static void host_log_bridge(int level, const char *msg, void *user) {
    N3k0Host *h = (N3k0Host *)user;
    if (!h) return;
    if (level == N3K0_LOG_ERROR) host_emit(h, N3K0_EV_ERROR, msg);
    else if (level == N3K0_LOG_WARN) host_emit(h, N3K0_EV_WARN, msg);
}

/* 100% wait-free RT telemetry publisher (uses unified n3k0_engine_snapshot_telemetry) */
static void host_publish_telemetry(N3k0Engine *e, void *user) {
    N3k0Host *h = (N3k0Host *)user;
    if (!h || !e) return;
    N3k0FullTelemetry snap;
    if (!n3k0_engine_snapshot_telemetry(e, h->pub_counter + 1u, 0, &snap)) return;
    h->pub_counter = snap.seq;

    uint64_t s = __atomic_load_n(&h->tel_seq, __ATOMIC_RELAXED);
    __atomic_store_n(&h->tel_seq, s + 1u, __ATOMIC_RELEASE);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    n3k0_seqlock_write_words(h->tel_words, &snap, sizeof(snap));
    __atomic_store_n(&h->tel_seq, s + 2u, __ATOMIC_RELEASE);
}

static void *n3k0_live_thread(void *arg) {
    N3k0Host *h = (N3k0Host *)arg;
    /* Synchronize with n3k0_host_start() so h->th and h->th_started are visible
     * before any callback can inspect them (e.g. reentrant n3k0_host_stop). */
    pthread_mutex_lock(&h->cb_lock);
    pthread_mutex_unlock(&h->cb_lock);

    int rc = n3k0_session_run(h->sess);
    __atomic_store_n(&h->alive, 0, __ATOMIC_RELEASE);
    char code_buf[32];
    snprintf(code_buf, sizeof(code_buf), "%d", rc);
    host_emit(h, N3K0_EV_EXITED, code_buf);
    host_unref(h);
    return NULL;
}

N3k0Host *n3k0_host_start(const N3k0HostConfig *cfg, N3k0EventCb cb, void *user) {
    if (!cfg || !cfg->in_dev || !cfg->in_dev[0] || !cfg->out_dev || !cfg->out_dev[0]) return NULL;
    /* Reserve singleton slot and immediately release g_host_lifecycle_lock so session creation
     * and callbacks can never invert lock ordering against g_n3k0_log_lock or h->cb_lock. */
    pthread_mutex_lock(&g_host_lifecycle_lock);
    if (g_host_active) {
        pthread_mutex_unlock(&g_host_lifecycle_lock);
        return NULL;
    }
    g_host_active = 1;
    pthread_mutex_unlock(&g_host_lifecycle_lock);

    N3k0Host *h = (N3k0Host *)calloc(1, sizeof(N3k0Host));
    if (!h) {
        pthread_mutex_lock(&g_host_lifecycle_lock);
        g_host_active = 0;
        pthread_mutex_unlock(&g_host_lifecycle_lock);
        return NULL;
    }
    h->cb = cb;
    h->user = user;
    __atomic_store_n(&h->refcount, 1, __ATOMIC_RELEASE);
    pthread_mutex_init(&h->cb_lock, NULL);

    Params init_p = n3k0_params_default();
    int dummy_rl = 0;
    if (cfg->param_keys && cfg->param_vals && cfg->param_count > 0) {
        for (int i = 0; i < cfg->param_count; i++) {
            if (cfg->param_keys[i]) {
                n3k0_apply_param_key(&init_p, &dummy_rl, cfg->param_keys[i], cfg->param_vals[i]);
            }
        }
    }

    N3k0SessionConfig scfg;
    memset(&scfg, 0, sizeof(scfg));
    scfg.in_dev = cfg->in_dev;
    scfg.out_dev = cfg->out_dev;
    scfg.mon_dev = cfg->mon_dev;
    scfg.low_latency = cfg->low_latency ? 1 : 0;
    scfg.echo_cancel = cfg->echo_cancel ? 1 : 0;
    scfg.f0_init = cfg->f0_init;
    scfg.timbre_init = cfg->timbre_init;
    scfg.h12_init = cfg->h12_init;
    scfg.conf_init = cfg->conf_init;
    scfg.initial_params = init_p;
    scfg.rvc_voice = cfg->rvc_voice;
    scfg.rvc_voice2 = cfg->rvc_voice2;
    scfg.rvc_vec = cfg->rvc_vec;
    scfg.rvc_fcpe = cfg->rvc_fcpe;
    scfg.rvc_index = cfg->rvc_index;
    scfg.meanvc_dir = cfg->meanvc_dir;
    scfg.meanvc_ref = cfg->meanvc_ref;
    scfg.meanvc_ref2 = cfg->meanvc_ref2;
    scfg.pcnsf_model = cfg->pcnsf_model;
    scfg.seedvc_dir = cfg->seedvc_dir;
    scfg.seedvc_ref = cfg->seedvc_ref;
    scfg.on_event = host_sess_event;
    scfg.on_meter = host_publish_telemetry;
    scfg.user = h;

    n3k0_log_set_cb(host_log_bridge, h);
    h->sess = n3k0_session_create(&scfg);
    if (!h->sess) {
        n3k0_log_set_cb(NULL, NULL);
        pthread_mutex_lock(&h->cb_lock);
        h->cb = NULL;
        h->user = NULL;
        pthread_mutex_unlock(&h->cb_lock);
        while (__atomic_load_n(&h->cb_inflight, __ATOMIC_ACQUIRE) != 0) {
#ifdef _WIN32
            Sleep(1);
#else
            usleep(50);
#endif
        }
        host_unref(h);
        return NULL;
    }

    __atomic_store_n(&h->alive, 1, __ATOMIC_RELEASE);
    /* Hold cb_lock across pthread_create so n3k0_live_thread observes h->th and h->th_started == 1
     * before entering n3k0_session_run or emitting any event callback. */
    pthread_mutex_lock(&h->cb_lock);
    __atomic_fetch_add(&h->refcount, 1, __ATOMIC_ACQ_REL);
    int pc_rc = pthread_create(&h->th, NULL, n3k0_live_thread, h);
    if (pc_rc == 0) {
        h->th_started = 1;
        pthread_mutex_unlock(&h->cb_lock);
        return h;
    }
    __atomic_fetch_sub(&h->refcount, 1, __ATOMIC_ACQ_REL);
    h->cb = NULL;
    h->user = NULL;
    pthread_mutex_unlock(&h->cb_lock);

    __atomic_store_n(&h->alive, 0, __ATOMIC_RELEASE);
    n3k0_log_set_cb(NULL, NULL);
    while (__atomic_load_n(&h->cb_inflight, __ATOMIC_ACQUIRE) != 0) {
#ifdef _WIN32
        Sleep(1);
#else
        usleep(50);
#endif
    }
    host_unref(h);
    return NULL;
}

void n3k0_host_stop(N3k0Host *h) {
    if (!h) return;
    if (__atomic_exchange_n(&h->stop_called, 1, __ATOMIC_ACQ_REL) != 0) return;

    /* g_host_active remains 1 until host_final_destroy() runs (refcount == 0), serializing
     * starts without holding g_host_lifecycle_lock across thread join or callback drain. */
    n3k0_log_set_cb(NULL, NULL);
    pthread_mutex_lock(&h->cb_lock);
    h->cb = NULL;
    h->user = NULL;
    int started = h->th_started;
    pthread_t th = h->th;
    int is_live_thread = started && pthread_equal(pthread_self(), th);
    if (is_live_thread) {
        h->th_started = 0;
    }
    pthread_mutex_unlock(&h->cb_lock);

    if (h->sess) n3k0_session_request_stop(h->sess);

    if (is_live_thread) {
        /* Reentrant stop from inside a live-thread event callback: detach the live thread
         * and release only the owner ref. h->sess, h->cb_lock, and h stay alive until
         * host_emit() and n3k0_live_thread() finish unwinding and drop refcount to 0. */
        pthread_detach(th);
        host_unref(h);
        return;
    }

    if (started) {
        pthread_join(th, NULL);
        pthread_mutex_lock(&h->cb_lock);
        h->th_started = 0;
        pthread_mutex_unlock(&h->cb_lock);
    }

    int self_depth = g_host_cb_depth;
    while (__atomic_load_n(&h->cb_inflight, __ATOMIC_ACQUIRE) > self_depth) {
#ifdef _WIN32
        Sleep(1);
#else
        usleep(50);
#endif
    }
    /* Releases owner ref: destroys immediately when self_depth == 0, or defers to the
     * outer host_emit() frame on this thread when called reentrantly from a log callback. */
    host_unref(h);
}

int n3k0_host_is_alive(const N3k0Host *h) {
    return h ? __atomic_load_n(&h->alive, __ATOMIC_ACQUIRE) : 0;
}

int n3k0_host_set_param_id(N3k0Host *h, int param_id, double val) {
    return (h && h->sess) ? n3k0_session_set_param_id(h->sess, param_id, val) : 0;
}

int n3k0_host_set_params_id_batch(N3k0Host *h, const N3k0ParamKv *items, int count) {
    return (h && h->sess) ? n3k0_session_set_params_id_batch(h->sess, items, count) : 0;
}

int n3k0_host_param_id_from_key(const char *key) {
    return n3k0_param_id_from_key(key);
}

void n3k0_host_relearn(N3k0Host *h) {
    if (h && h->sess) n3k0_session_relearn(h->sess);
}

void n3k0_host_record_start(N3k0Host *h, const char *wet_path, const char *dry_path) {
    if (h && h->sess && wet_path && wet_path[0]) {
        n3k0_session_record_start_pair(h->sess, wet_path, dry_path ? dry_path : "");
    }
}

void n3k0_host_record_stop(N3k0Host *h) {
    if (h && h->sess) n3k0_session_record_stop(h->sess);
}

void n3k0_host_rvc_load(N3k0Host *h, const char *voice, const char *voice2,
                        const char *vec, const char *fcpe, const char *index) {
    if (h && h->sess) n3k0_session_rvc_load(h->sess, voice, voice2, vec, fcpe, index);
}

void n3k0_host_rvc_unload(N3k0Host *h) {
    if (h && h->sess) n3k0_session_rvc_unload(h->sess);
}

void n3k0_host_meanvc_load(N3k0Host *h, const char *dir, const char *ref1,
                           const char *ref2, int preset) {
    if (h && h->sess) n3k0_session_meanvc_load(h->sess, dir, ref1, ref2, preset);
}

void n3k0_host_meanvc_unload(N3k0Host *h) {
    if (h && h->sess) n3k0_session_meanvc_unload(h->sess);
}

void n3k0_host_pcnsf_load(N3k0Host *h, const char *model_path) {
    if (h && h->sess) n3k0_session_pcnsf_load(h->sess, model_path);
}

void n3k0_host_pcnsf_unload(N3k0Host *h) {
    if (h && h->sess) n3k0_session_pcnsf_unload(h->sess);
}

void n3k0_host_seedvc_load(N3k0Host *h, const char *dir, const char *ref_path) {
    if (h && h->sess) n3k0_session_seedvc_load(h->sess, dir, ref_path);
}

void n3k0_host_seedvc_unload(N3k0Host *h) {
    if (h && h->sess) n3k0_session_seedvc_unload(h->sess);
}

int n3k0_host_poll_telemetry(N3k0Host *h, N3k0FullTelemetry *out) {
    if (!h || !out) return 0;
    uint64_t prev_seq = out->seq;
    N3k0FullTelemetry snap;
    for (int attempt = 0; attempt < 8; attempt++) {
        uint64_t s1 = __atomic_load_n(&h->tel_seq, __ATOMIC_ACQUIRE);
        if (s1 == 0u || (s1 & 1u) != 0u) continue;
        n3k0_seqlock_read_words(&snap, h->tel_words, sizeof(snap));
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        uint64_t s2 = __atomic_load_n(&h->tel_seq, __ATOMIC_ACQUIRE);
        if (s1 == s2) {
            if (snap.seq == 0u || snap.seq == prev_seq) return 0;
            *out = snap;
            return 1;
        }
    }
    return 0;
}

void n3k0_host_get_abi_layout(N3k0AbiLayout *out) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->tel_size = sizeof(N3k0FullTelemetry);
    out->off_size = sizeof(N3k0OfflineStats);
    out->cfg_size = sizeof(N3k0HostConfig);
    out->kv_size = sizeof(N3k0ParamKv);
    out->sched_size = sizeof(N3k0ScheduledParam);
    out->param_count = (int)N3K0_PARAM_COUNT;
    out->off_tel_in_db = offsetof(N3k0FullTelemetry, in_db);
    out->off_tel_rvc_state = offsetof(N3k0FullTelemetry, rvc_state);
    out->off_tel_spec_post = offsetof(N3k0FullTelemetry, spec_post);
    out->off_off_final_lat = offsetof(N3k0OfflineStats, final_latency_samples);
    out->off_off_rvc_sr = offsetof(N3k0OfflineStats, rvc_sr);
}

void n3k0_host_set_ort_lib_hint(const char *path) {
    n3k0_ort_set_lib_hint(path);
}

void n3k0_host_set_asset_dir(const char *dir) {
    n3k0_ort_set_asset_dir(dir);
}

void n3k0_host_set_asset_override(const char *rel_path, const char *target_path) {
    n3k0_ort_set_asset_override(rel_path, target_path);
}

/* ------------------------------------------------------------------ */
/* Native Platform Enumeration, Linux Graph Control & Sample Player   */
/* ------------------------------------------------------------------ */
int n3k0_host_list_linux_devices(char *json_buf, size_t buf_cap) {
#ifndef _WIN32
    return n3k0_la_list_devices_json(json_buf, buf_cap);
#else
    (void)json_buf;
    (void)buf_cap;
    return -1;
#endif
}

int n3k0_linux_graph_snapshot(char *json_buf, size_t buf_cap) {
#ifndef _WIN32
    return n3k0_la_graph_snapshot_json(json_buf, buf_cap);
#else
    (void)json_buf;
    (void)buf_cap;
    return -1;
#endif
}

uint64_t n3k0_linux_graph_event_seq(void) {
#ifndef _WIN32
    return n3k0_la_graph_event_seq();
#else
    return 0u;
#endif
}

int n3k0_linux_set_default_source(const char *source_name) {
#ifndef _WIN32
    return n3k0_la_set_default_source(source_name);
#else
    (void)source_name;
    return -1;
#endif
}

int n3k0_linux_move_sink_input(uint32_t idx, const char *sink_name) {
#ifndef _WIN32
    return n3k0_la_move_sink_input(idx, sink_name);
#else
    (void)idx;
    (void)sink_name;
    return -1;
#endif
}

int n3k0_linux_move_source_output(uint32_t idx, const char *source_name) {
#ifndef _WIN32
    return n3k0_la_move_source_output(idx, source_name);
#else
    (void)idx;
    (void)source_name;
    return -1;
#endif
}

int n3k0_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                         float gain, double start_frac) {
#ifdef _WIN32
    return n3k0_win_sample_play_f32(pcm, n_samples, device_name, gain, start_frac);
#else
    return n3k0_la_sample_play_f32(pcm, n_samples, device_name, gain, start_frac);
#endif
}

void n3k0_sample_stop(void) {
#ifdef _WIN32
    n3k0_win_sample_stop();
#else
    n3k0_la_sample_stop();
#endif
}

int n3k0_sample_is_playing(void) {
#ifdef _WIN32
    return n3k0_win_sample_is_playing();
#else
    return n3k0_la_sample_is_playing();
#endif
}

double n3k0_sample_progress_frac(void) {
#ifdef _WIN32
    return n3k0_win_sample_progress_frac();
#else
    return n3k0_la_sample_progress_frac();
#endif
}

/* ------------------------------------------------------------------ */
/* Parallel Reentrant Offline DSP Processor + Extended Test API        */
/* ------------------------------------------------------------------ */
static void record_latency_seen(N3k0OfflineStats *st, uint32_t lat) {
    if (!st) return;
    for (int i = 0; i < st->latencies_count; i++) {
        if (st->latencies_seen[i] == lat) return;
    }
    if (st->latencies_count < 8) {
        st->latencies_seen[st->latencies_count++] = lat;
    }
}

static int sched_enables_key(const N3k0ScheduledParam *sched, int sched_count, const char *key) {
    if (!sched || sched_count <= 0 || !key) return 0;
    int n_sc = sched_count > 64 ? 64 : sched_count;
    for (int k = 0; k < n_sc; k++) {
        if (sched[k].key && strcmp(sched[k].key, key) == 0 && sched[k].val > 0.5) return 1;
    }
    return 0;
}

int n3k0_host_process_offline_v2(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const N3k0ScheduledParam *sched, int sched_count,
    const N3k0OfflineModels *models,
    int trim_latency, const volatile int *cancel_flag,
    N3k0OfflineStats *out_stats) {
    if (!in_f32 || !out_f32 || n_samples == 0 ||
        n_samples > (SIZE_MAX / sizeof(float)) - 65536u) return -1;
    if (out_stats) memset(out_stats, 0, sizeof(*out_stats));

    Params p = n3k0_params_default();
    int dummy_rl = 0;
    if (param_keys && param_vals && param_count > 0) {
        for (int i = 0; i < param_count; i++) {
            if (param_keys[i]) n3k0_apply_param_key(&p, &dummy_rl, param_keys[i], param_vals[i]);
        }
    }

    N3k0EngineInitOpts opts;
    memset(&opts, 0, sizeof(opts));
    opts.initial_params = p;
    opts.low_latency = low_latency ? 1 : 0;
    opts.is_offline = 1;
    opts.f0_init = f0_init;
    opts.timbre_init = timbre_init;
    opts.h12_init = h12_init;
    opts.conf_init = conf_init;
    if (models) {
        if (p.rvc_enable || sched_enables_key(sched, sched_count, "rvc_enable")) {
            opts.rvc_voice = models->rvc_voice;
            opts.rvc_voice2 = models->rvc_voice2;
            opts.rvc_vec = models->rvc_vec;
            opts.rvc_fcpe = models->rvc_fcpe;
            opts.rvc_index = models->rvc_index;
        }
        if (p.meanvc_enable || sched_enables_key(sched, sched_count, "meanvc_enable")) {
            opts.meanvc_dir = models->meanvc_dir;
            opts.meanvc_ref = models->meanvc_ref;
            opts.meanvc_ref2 = models->meanvc_ref2;
        }
        if (p.pcnsf_enable || sched_enables_key(sched, sched_count, "pcnsf_enable")) {
            opts.pcnsf_model = models->pcnsf_model;
            opts.load_pcnsf = 1;
        }
        if (p.seedvc_enable || sched_enables_key(sched, sched_count, "seedvc_enable")) {
            opts.seedvc_dir = models->seedvc_dir;
            opts.seedvc_ref = models->seedvc_ref;
        }
    } else if (p.pcnsf_enable || sched_enables_key(sched, sched_count, "pcnsf_enable")) {
        opts.load_pcnsf = 1;
    }

    n3k0_log_set_thread_suppress(1);
    N3k0Engine *e = n3k0_engine_create(&opts);
    if (!e) {
        n3k0_log_set_thread_suppress(0);
        return -2;
    }

    unsigned total_lat = n3k0_engine_calc_initial_offline_latency(e);
    if (n_samples > SIZE_MAX - (size_t)total_lat - (size_t)BLOCK_SIZE) {
        n3k0_engine_destroy(e);
        n3k0_log_set_thread_suppress(0);
        return -1;
    }
    if (out_stats) {
        out_stats->initial_latency_samples = total_lat;
        record_latency_seen(out_stats, total_lat);
    }

    int sched_done[64];
    int n_sched = (sched && sched_count > 0) ? (sched_count > 64 ? 64 : sched_count) : 0;
    memset(sched_done, 0, sizeof(sched_done));

    float blk_in[BLOCK_SIZE], blk_out[BLOCK_SIZE];
    size_t skip = trim_latency ? (size_t)total_lat : 0u;
    size_t total_in = n_samples + skip;
    size_t out_written = 0;
    long blocks = 0;
    int cancelled = 0;

    for (size_t pos = 0; pos < total_in; pos += BLOCK_SIZE) {
        if (cancel_flag && __atomic_load_n(cancel_flag, __ATOMIC_ACQUIRE)) {
            cancelled = 1;
            break;
        }
        double cur_sec = (double)blocks * BLOCK_SIZE / SAMPLE_RATE;
        for (int k = 0; k < n_sched; k++) {
            if (!sched_done[k] && cur_sec >= sched[k].at_sec) {
                if (sched[k].key) n3k0_engine_set_param_key(e, sched[k].key, sched[k].val);
                sched_done[k] = 1;
            }
        }
        for (size_t i = 0; i < BLOCK_SIZE; i++) {
            size_t idx = pos + i;
            blk_in[i] = (idx < n_samples) ? in_f32[idx] : 0.0f;
        }
        n3k0_engine_process(e, blk_in, blk_out);
        for (size_t i = 0; i < BLOCK_SIZE; i++) {
            size_t abs_i = pos + i;
            if (abs_i >= skip && out_written < n_samples) {
                out_f32[out_written++] = blk_out[i];
            }
        }
        blocks++;
        if (out_stats && (blocks % 24 == 0)) {
            record_latency_seen(out_stats, n3k0_engine_calc_dsp_latency(e));
        }
    }
    while (out_written < n_samples) out_f32[out_written++] = 0.0f;

    if (out_stats) {
        n3k0_engine_fill_offline_stats(e, out_stats);
        record_latency_seen(out_stats, out_stats->final_latency_samples);
    }

    n3k0_engine_destroy(e);
    n3k0_log_set_thread_suppress(0);
    return cancelled ? -4 : 0;
}

int n3k0_host_process_offline_ex(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const N3k0ScheduledParam *sched, int sched_count,
    const char *rvc_voice, const char *rvc_voice2, const char *rvc_vec,
    const char *rvc_fcpe, const char *rvc_index,
    int trim_latency, const volatile int *cancel_flag,
    N3k0OfflineStats *out_stats) {
    N3k0OfflineModels m;
    memset(&m, 0, sizeof(m));
    m.rvc_voice = rvc_voice;
    m.rvc_voice2 = rvc_voice2;
    m.rvc_vec = rvc_vec;
    m.rvc_fcpe = rvc_fcpe;
    m.rvc_index = rvc_index;
    return n3k0_host_process_offline_v2(
        in_f32, out_f32, n_samples, low_latency, f0_init, timbre_init, h12_init, conf_init,
        param_keys, param_vals, param_count, sched, sched_count, &m,
        trim_latency, cancel_flag, out_stats);
}

/* Cross-platform in-process GTCRN async-load mid-stream transition regression test.
 * Runs BOTH deterministic offline sync transition AND live async (worker + primer +
 * rapid OFF->ON toggle) passes to verify zero silence gap and SPSC/primer safety. */
static int run_gtcrn_transition_pass(int is_offline, int *out_max_zero_run, int *out_active) {
    Params p = n3k0_params_default();
    p.denoise = 0.85;
    p.denoise_mode = 1;
    p.pitch_mode = PITCH_OFF;
    p.formant = 1.0;
    p.auto_formant = 0;
    p.auto_gate = 0;
    p.gate_db = -90.0;
    p.auto_level = 0;
    p.comp = 0.0;
    p.wet = 1.0;

    N3k0EngineInitOpts opts;
    memset(&opts, 0, sizeof(opts));
    opts.initial_params = p;
    opts.is_offline = is_offline ? 1 : 0;
    opts.h12_init = NAN;
    opts.conf_init = NAN;

    N3k0Engine *e = n3k0_engine_create(&opts);
    if (!e) return -2;

    if (!is_offline) {
        /* Wait up to 3 s for background ORT GTCRN session load to settle */
        for (int w = 0; w < 300 && !n3k0_engine_gtcrn_is_available(e); w++) {
#ifdef _WIN32
            Sleep(10);
#else
            usleep(10000);
#endif
        }
    }
    if (!n3k0_engine_gtcrn_is_available(e)) {
        n3k0_engine_destroy(e);
        return 1;
    }

    n3k0_engine_test_set_gtcrn_available(e, 0);
    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    int max_zero = 0, cur_zero = 0;
    const double sr = (double)SAMPLE_RATE;
    size_t sample_idx = 0;
    const int n_blocks = is_offline ? 180 : 240;

    for (int blk = 0; blk < n_blocks; blk++) {
        if (blk == 60) {
            n3k0_engine_test_set_gtcrn_available(e, 1);
        }
        if (!is_offline) {
            /* Exercise rapid OFF->ON mid-stream toggle (tests prime SPSC guard + dirty_state) */
            if (blk == 135) n3k0_engine_set_param_key(e, "denoise_mode", 0.0);
            if (blk == 145) n3k0_engine_set_param_key(e, "denoise_mode", 1.0);
        }
        for (int i = 0; i < BLOCK_SIZE; i++) {
            double t = (double)(sample_idx++) / sr;
            in[i] = (float)(0.25 * sin(2.0 * M_PI * 220.0 * t) + 0.12 * sin(2.0 * M_PI * 440.0 * t));
        }
        n3k0_engine_process(e, in, out);
        if (!is_offline) {
            /* Pace near real-time (5.33 ms/block) so async primer & worker run concurrently */
#ifdef _WIN32
            Sleep(4);
#else
            usleep(4000);
#endif
        }
        if (blk >= 45) {
            for (int i = 0; i < BLOCK_SIZE; i++) {
                if (fabsf(out[i]) < 1e-6f) {
                    cur_zero++;
                    if (cur_zero > max_zero) max_zero = cur_zero;
                } else {
                    cur_zero = 0;
                }
            }
        }
    }

    int active = n3k0_engine_gtcrn_is_active(e);
    n3k0_engine_destroy(e);
    if (out_max_zero_run) *out_max_zero_run = max_zero;
    if (out_active) *out_active = active;
    return 0;
}

int n3k0_host_test_gtcrn_async_zero_gap(int *out_max_zero_run, int *out_active) {
    if (out_max_zero_run) *out_max_zero_run = 0;
    if (out_active) *out_active = 0;

    n3k0_log_set_thread_suppress(1);
    int z_sync = 0, a_sync = 0;
    int rc = run_gtcrn_transition_pass(1, &z_sync, &a_sync);
    if (rc != 0) {
        n3k0_log_set_thread_suppress(0);
        return rc;
    }

    int z_async = 0, a_async = 0;
    rc = run_gtcrn_transition_pass(0, &z_async, &a_async);
    n3k0_log_set_thread_suppress(0);
    if (rc != 0) return rc;

    if (out_max_zero_run) *out_max_zero_run = z_sync > z_async ? z_sync : z_async;
    if (out_active) *out_active = (a_sync && a_async) ? 1 : 0;
    return 0;
}

/* ------------------------------------------------------------------ */
/* N3K0 In-Process Engine Host API Implementation (v4.1)               */
/* Compiles voicechanger_engine.c without main() and exposes direct    */
/* C FFI lifecycle, wait-free seqlock telemetry, native device list,   */
/* monitor-targeted in-memory sample playback, and parallel offline    */
/* DSP processing + test instrumentation.                              */
/* ------------------------------------------------------------------ */
#define N3K0_ENGINE_NO_MAIN 1
#include "../voicechanger_engine.c"
#include "n3k0_session.h"
#include "n3k0_engine_api.h"

#define N3K0_TEL_WORDS ((sizeof(N3k0FullTelemetry) + 3u) / 4u)

struct N3k0Host {
    char in_dev[256];
    char out_dev[256];
    char mon_dev[256];
    int low_latency;
    int echo_cancel;
    double f0_init;
    double timbre_init;
    double h12_init;
    double conf_init;

    N3k0EventCb cb;
    void *user;
    pthread_mutex_t cb_lock;

    pthread_t th;
    int th_started;
    int alive; /* atomic */

    /* True wait-free C11 seqlock (zero mutex locks on the RT DSP audio thread!) */
    uint64_t tel_seq; /* atomic: odd = write in progress, even = coherent snapshot */
    uint64_t pub_counter;
    uint32_t tel_words[N3K0_TEL_WORDS];
};

static pthread_mutex_t g_host_lifecycle_lock = PTHREAD_MUTEX_INITIALIZER;
static int g_host_active = 0;

static void host_emit(N3k0Host *h, int kind, const char *msg) {
    if (!h) return;
    pthread_mutex_lock(&h->cb_lock);
    N3k0EventCb cb = h->cb;
    void *user = h->user;
    if (cb) cb(kind, msg ? msg : "", user);
    pthread_mutex_unlock(&h->cb_lock);
}

static void host_sess_event(int kind, const char *msg, void *user) {
    host_emit((N3k0Host *)user, kind, msg);
}

/* 100% wait-free RT telemetry publisher (zero mutexes, zero syscalls) */
static void host_publish_telemetry(Engine *e, void *user) {
    N3k0Host *h = (N3k0Host *)user;
    if (!h || !e || e->m_blocks < 8) return;
    double n = (double)e->m_blocks * BLOCK_SIZE;
    double pitch_prog = e->pt.ready ? 1.0 : (double)e->pt.init_n / PT_INIT_N;
    double timbre_prog = e->tt.ready ? e->tt.conf : 0.0;
    double prof_conf = 0.0;
    if (e->pt.ready && e->tt.ready) prof_conf = fmin(clampd(e->pt.n_eff / 200.0, 0.0, 1.0), e->tt.conf);
    else if (e->pt.ready) prof_conf = clampd(e->pt.n_eff / 200.0, 0.0, 1.0);
    else if (e->tt.ready) prof_conf = e->tt.conf;

    double np_lat_ms = (e->np.mix > 0.01 && __atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE))
                           ? (1000.0 * __atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                           : 0.0;
    int np_en = __atomic_load_n(&g_rt_np_en, __ATOMIC_ACQUIRE);
    double dn_s = (double)n3k0_load_f32_bits(&g_rt_dn_bits);
    int dn_mode = __atomic_load_n(&g_rt_dn_mode, __ATOMIC_ACQUIRE);
    int spec_en = __atomic_load_n(&g_rt_spec_en, __ATOMIC_ACQUIRE);
    int rvc_en = __atomic_load_n(&g_rt_rvc_en, __ATOMIC_ACQUIRE);

    double dn_lat_ms = 0.0;
    double dn_att_db = 0.0;
    if (dn_s > 0.001) {
        if (dn_mode == 1 && __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE)) {
            dn_lat_ms = 1000.0 * (double)gtcrn_latency_samples(&e->gtcrn) / SAMPLE_RATE;
            dn_att_db = e->gtcrn.last_att_db;
        } else {
            dn_lat_ms = 1000.0 * DN_HOP / SAMPLE_RATE;
            dn_att_db = e->dn.last_att_db;
        }
    }
    int rvc_ready = __atomic_load_n(&e->rvc.ready, __ATOMIC_ACQUIRE);
    int rvc_loading = __atomic_load_n(&e->rvc.loading, __ATOMIC_ACQUIRE);
    int rvc_failed = __atomic_load_n(&e->rvc.failed, __ATOMIC_ACQUIRE);
    int rvc_st = 0;
    if (rvc_loading) rvc_st = 3;
    else if (rvc_ready && rvc_en && e->rvc.mix > 0.5) rvc_st = 1;
    else if (rvc_ready) rvc_st = 2;
    else if (rvc_failed) rvc_st = -1;

    double rvc_ms = 0.1 * (double)__atomic_load_n(&e->rvc.last_ms_x10, __ATOMIC_ACQUIRE);
    int rvc_ep = __atomic_load_n(&e->rvc.ep_active_pub, __ATOMIC_ACQUIRE);
    int rvc_sr = __atomic_load_n(&e->rvc.sr_pub, __ATOMIC_ACQUIRE);
    double io_samples = (e->io_lat_samples > 0.0) ? e->io_lat_samples
                                                  : (
#ifdef _WIN32
                                                        3.0
#else
                                                        (e->low_latency ? 1.5 : 2.0)
#endif
                                                        * (double)BLOCK_SIZE);
    double total_lat_ms = (rvc_st == 1 && e->rvc.latency_samples > 0)
                              ? (1000.0 * ((double)e->rvc.latency_samples + io_samples) / SAMPLE_RATE +
                                 e->extra_lat_ms + dn_lat_ms)
                              : (1000.0 * ((double)e->latency + io_samples) / SAMPLE_RATE +
                                 e->extra_lat_ms + np_lat_ms + dn_lat_ms);

    N3k0FullTelemetry snap;
    memset(&snap, 0, sizeof(snap));
    snap.seq = ++h->pub_counter;
    snap.in_db = 10.0 * log10(e->m_in_sq / n + 1e-12);
    snap.in_pk_db = 20.0 * log10(e->m_in_peak + 1e-9);
    snap.out_db = 10.0 * log10(e->m_out_sq / n + 1e-12);
    snap.out_pk_db = 20.0 * log10(e->m_peak + 1e-9);
    snap.gate_gain = e->gate_gain;
    snap.f0_hz = (double)e->ps.last_f0;
    snap.f0_est_hz = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0;
    snap.cur_st = e->cur_st;
    snap.pready = e->pt.ready;
    snap.pprog = pitch_prog;
    snap.formant_cur = e->formant_cur;
    snap.timbre_est = e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0;
    snap.tprog = timbre_prog;
    snap.gthr_db = e->gate_thr_db;
    snap.noise_db = e->noise_db;
    snap.lvl_gain_db = e->lvl_gain_db;
    snap.contour_st = e->contour_st;
    snap.h1_boost_db = e->backend == BK_CEP ? e->cep.h1_boost_db : e->sf.h1_boost_db;
    snap.lat_ms = total_lat_ms;
    snap.backend = e->backend;
    snap.vbins = e->tt.n_vbins;
    snap.spk_sw = e->spk_sw_count;
    snap.h12_ema = e->backend == BK_CEP ? e->cep.h12_ema : e->sf.h12_ema;
    snap.prof_conf = prof_conf;
    snap.relearn_epoch = e->relearn_epoch;
    snap.np_state = (__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && e->np.mix > 0.5)
                        ? 1
                        : (__atomic_load_n(&e->np.init_tried, __ATOMIC_ACQUIRE) &&
                           !__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && np_en)
                              ? -1
                              : 0;
    snap.f1_hz = e->tt.last_f1;
    snap.f2_hz = e->tt.last_f2;
    snap.denoise = dn_s;
    snap.denoise_mode = dn_mode;
    snap.dn_att_db = dn_att_db;
    snap.comp_gr_db = e->comp_gr_db;
    snap.rvc_state = rvc_st;
    snap.rvc_ms = rvc_ms;
    snap.rvc_ep = rvc_ep;
    snap.rvc_sr = rvc_sr;
    snap.io_xruns = e->io_xruns;
    snap.spec_valid = spec_en ? 1 : 0;
    if (spec_en) {
        for (int b = 0; b < N3K0_SPEC_BANDS; b++) {
            snap.spec_pre[b] = e->spec.pre_db[b];
            snap.spec_post[b] = e->spec.post_db[b];
        }
    }

    uint64_t s = __atomic_load_n(&h->tel_seq, __ATOMIC_RELAXED);
    __atomic_store_n(&h->tel_seq, s + 1u, __ATOMIC_RELEASE);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    n3k0_seqlock_write_words(h->tel_words, &snap, sizeof(snap));
    __atomic_store_n(&h->tel_seq, s + 2u, __ATOMIC_RELEASE);

    e->m_in_sq = e->m_in_peak = e->m_out_sq = e->m_peak = 0.0;
    e->m_blocks = 0;
}

static void *n3k0_live_thread(void *arg) {
    N3k0Host *h = (N3k0Host *)arg;
    N3k0LiveSessionConfig scfg;
    memset(&scfg, 0, sizeof(scfg));
    scfg.in_dev = h->in_dev;
    scfg.out_dev = h->out_dev;
    scfg.mon_dev = h->mon_dev[0] ? h->mon_dev : NULL;
    scfg.low_latency = h->low_latency;
    scfg.echo_cancel = h->echo_cancel;
    scfg.f0_init = h->f0_init;
    scfg.timbre_init = h->timbre_init;
    scfg.h12_init = h->h12_init;
    scfg.conf_init = h->conf_init;
    scfg.spawn_stdin_thread = 0;
    scfg.on_event = host_sess_event;
    scfg.on_meter = host_publish_telemetry;
    scfg.user = h;

    int rc = n3k0_run_live_session(&scfg);
    __atomic_store_n(&h->alive, 0, __ATOMIC_RELEASE);
    char code_buf[32];
    snprintf(code_buf, sizeof(code_buf), "%d", rc);
    host_emit(h, N3K0_EV_EXITED, code_buf);
    return NULL;
}

N3k0Host *n3k0_host_start(const N3k0HostConfig *cfg, N3k0EventCb cb, void *user) {
    if (!cfg || !cfg->in_dev || !cfg->in_dev[0] || !cfg->out_dev || !cfg->out_dev[0]) return NULL;
    pthread_mutex_lock(&g_host_lifecycle_lock);
    if (g_host_active) {
        pthread_mutex_unlock(&g_host_lifecycle_lock);
        return NULL;
    }
    N3k0Host *h = (N3k0Host *)calloc(1, sizeof(N3k0Host));
    if (!h) {
        pthread_mutex_unlock(&g_host_lifecycle_lock);
        return NULL;
    }
    snprintf(h->in_dev, sizeof(h->in_dev), "%s", cfg->in_dev);
    snprintf(h->out_dev, sizeof(h->out_dev), "%s", cfg->out_dev);
    if (cfg->mon_dev && cfg->mon_dev[0]) snprintf(h->mon_dev, sizeof(h->mon_dev), "%s", cfg->mon_dev);
    h->low_latency = cfg->low_latency ? 1 : 0;
    h->echo_cancel = cfg->echo_cancel ? 1 : 0;
    h->f0_init = cfg->f0_init;
    h->timbre_init = cfg->timbre_init;
    h->h12_init = cfg->h12_init;
    h->conf_init = cfg->conf_init;
    h->cb = cb;
    h->user = user;
    pthread_mutex_init(&h->cb_lock, NULL);

    /* Reset global session parameters cleanly before starting */
    pthread_mutex_lock(&g_lock);
    g_p = g_p_defaults;
    g_relearn = 0;
    g_dirty = 1;
    g_rvc_cmd = 0;
    g_rvc_voice[0] = g_rvc_voice2[0] = g_rvc_vec[0] = g_rvc_fcpe[0] = g_rvc_index[0] = '\0';
    if (cfg->param_keys && cfg->param_vals && cfg->param_count > 0) {
        for (int i = 0; i < cfg->param_count; i++) {
            if (cfg->param_keys[i])
                apply_param_locked(&g_p, &g_relearn, cfg->param_keys[i], cfg->param_vals[i]);
        }
    }
    n3k0_live_publish_params_locked();
    if (cfg->rvc_voice && cfg->rvc_voice[0] && cfg->rvc_vec && cfg->rvc_vec[0]) {
        snprintf(g_rvc_voice, sizeof(g_rvc_voice), "%s", cfg->rvc_voice);
        snprintf(g_rvc_voice2, sizeof(g_rvc_voice2), "%s", cfg->rvc_voice2 ? cfg->rvc_voice2 : "");
        snprintf(g_rvc_vec, sizeof(g_rvc_vec), "%s", cfg->rvc_vec);
        snprintf(g_rvc_fcpe, sizeof(g_rvc_fcpe), "%s", cfg->rvc_fcpe ? cfg->rvc_fcpe : "");
        snprintf(g_rvc_index, sizeof(g_rvc_index), "%s", cfg->rvc_index ? cfg->rvc_index : "");
        g_rvc_cmd = 1;
        __atomic_store_n(&g_rvc_pending, 1, __ATOMIC_RELEASE);
    }
    pthread_mutex_unlock(&g_lock);

    __atomic_store_n(&g_running, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&h->alive, 1, __ATOMIC_RELEASE);
    if (pthread_create(&h->th, NULL, n3k0_live_thread, h) != 0) {
        __atomic_store_n(&h->alive, 0, __ATOMIC_RELEASE);
        pthread_mutex_destroy(&h->cb_lock);
        free(h);
        pthread_mutex_unlock(&g_host_lifecycle_lock);
        return NULL;
    }
    h->th_started = 1;
    g_host_active = 1;
    pthread_mutex_unlock(&g_host_lifecycle_lock);
    return h;
}

void n3k0_host_stop(N3k0Host *h) {
    if (!h) return;
    pthread_mutex_lock(&g_host_lifecycle_lock);
    pthread_mutex_lock(&h->cb_lock);
    h->cb = NULL;
    h->user = NULL;
    pthread_mutex_unlock(&h->cb_lock);

    __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
    wake_all();
    if (h->th_started) {
        pthread_join(h->th, NULL);
        h->th_started = 0;
    }
    wav_shutdown_threads();
    g_host_active = 0;
    pthread_mutex_destroy(&h->cb_lock);
    free(h);
    pthread_mutex_unlock(&g_host_lifecycle_lock);
}

int n3k0_host_is_alive(const N3k0Host *h) {
    if (!h) return 0;
    return __atomic_load_n(&h->alive, __ATOMIC_ACQUIRE);
}

int n3k0_host_set_param(N3k0Host *h, const char *key, double val) {
    if (!h || !key) return 0;
    return apply_param(key, val);
}

int n3k0_host_set_params_batch(N3k0Host *h, const char *const *keys, const double *vals, int count) {
    if (!h || !keys || !vals || count <= 0) return 0;
    int applied = 0;
    pthread_mutex_lock(&g_lock);
    for (int i = 0; i < count; i++) {
        if (keys[i] && apply_param_locked(&g_p, &g_relearn, keys[i], vals[i])) applied++;
    }
    if (applied > 0) {
        g_dirty = 1;
        n3k0_live_publish_params_locked();
    }
    pthread_mutex_unlock(&g_lock);
    return applied;
}

void n3k0_host_relearn(N3k0Host *h) {
    if (!h) return;
    pthread_mutex_lock(&g_lock);
    g_relearn = 1;
    g_dirty = 1;
    n3k0_live_publish_params_locked();
    pthread_mutex_unlock(&g_lock);
}

void n3k0_host_record_start(N3k0Host *h, const char *wet_path, const char *dry_path) {
    if (!h || !wet_path || !wet_path[0]) return;
    wav_start_pair(wet_path, dry_path ? dry_path : "");
}

void n3k0_host_record_stop(N3k0Host *h) {
    if (!h) return;
    wav_stop_all();
}

void n3k0_host_rvc_load(N3k0Host *h, const char *voice, const char *voice2,
                        const char *vec, const char *fcpe, const char *index) {
    if (!h) return;
    pthread_mutex_lock(&g_lock);
    snprintf(g_rvc_voice, sizeof(g_rvc_voice), "%s", voice ? voice : "");
    snprintf(g_rvc_voice2, sizeof(g_rvc_voice2), "%s", voice2 ? voice2 : "");
    snprintf(g_rvc_vec, sizeof(g_rvc_vec), "%s", vec ? vec : "");
    snprintf(g_rvc_fcpe, sizeof(g_rvc_fcpe), "%s", fcpe ? fcpe : "");
    snprintf(g_rvc_index, sizeof(g_rvc_index), "%s", index ? index : "");
    g_rvc_cmd = 1;
    __atomic_store_n(&g_rvc_pending, 1, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_lock);
}

void n3k0_host_rvc_unload(N3k0Host *h) {
    if (!h) return;
    pthread_mutex_lock(&g_lock);
    g_rvc_cmd = 2;
    __atomic_store_n(&g_rvc_pending, 1, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_lock);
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

void n3k0_host_set_ort_lib_hint(const char *path) {
    n3k0_ort_set_lib_hint(path);
}

#ifdef _WIN32
static int buf_append_str(char *buf, size_t cap, size_t *pos, const char *s) {
    size_t n = strlen(s);
    if (*pos + n >= cap) return -1;
    memcpy(buf + *pos, s, n);
    *pos += n;
    buf[*pos] = '\0';
    return 0;
}

static int buf_append_json_str(char *buf, size_t cap, size_t *pos, const char *s) {
    if (buf_append_str(buf, cap, pos, "\"") != 0) return -1;
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        char esc[8];
        if (*p == '"' || *p == '\\') {
            esc[0] = '\\';
            esc[1] = (char)*p;
            esc[2] = '\0';
            if (buf_append_str(buf, cap, pos, esc) != 0) return -1;
        } else if (*p < 0x20) {
            snprintf(esc, sizeof(esc), "\\u%04x", (unsigned)*p);
            if (buf_append_str(buf, cap, pos, esc) != 0) return -1;
        } else {
            esc[0] = (char)*p;
            esc[1] = '\0';
            if (buf_append_str(buf, cap, pos, esc) != 0) return -1;
        }
    }
    return buf_append_str(buf, cap, pos, "\"");
}
#endif

int n3k0_host_list_win_devices(char *json_buf, size_t buf_cap) {
#ifdef _WIN32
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
    int err = buf_append_str(json_buf, buf_cap, &pos, "{\"sources\":[");
    for (ma_uint32 i = 0; !err && i < ncap; i++) {
        if (i > 0) err = buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = buf_append_str(json_buf, buf_cap, &pos, "[");
        if (!err) err = buf_append_json_str(json_buf, buf_cap, &pos, cap[i].name);
        if (!err) err = buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = buf_append_json_str(json_buf, buf_cap, &pos, cap[i].name);
        if (!err) err = buf_append_str(json_buf, buf_cap, &pos, "]");
    }
    if (!err) err = buf_append_str(json_buf, buf_cap, &pos, "],\"sinks\":[");
    for (ma_uint32 i = 0; !err && i < nplay; i++) {
        if (i > 0) err = buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = buf_append_str(json_buf, buf_cap, &pos, "[");
        if (!err) err = buf_append_json_str(json_buf, buf_cap, &pos, play[i].name);
        if (!err) err = buf_append_str(json_buf, buf_cap, &pos, ",");
        if (!err) err = buf_append_json_str(json_buf, buf_cap, &pos, play[i].name);
        if (!err) err = buf_append_str(json_buf, buf_cap, &pos, "]");
    }
    if (!err) err = buf_append_str(json_buf, buf_cap, &pos, "]}");
    ma_context_uninit(&ctx);
    return err ? -1 : 0;
#else
    (void)json_buf;
    (void)buf_cap;
    return -1;
#endif
}

int n3k0_host_list_linux_devices(char *json_buf, size_t buf_cap) {
#ifndef _WIN32
    return la_list_linux_devices_json(json_buf, buf_cap);
#else
    (void)json_buf;
    (void)buf_cap;
    return -1;
#endif
}

int n3k0_linux_graph_snapshot(char *json_buf, size_t buf_cap) {
#ifndef _WIN32
    return la_linux_graph_snapshot_json(json_buf, buf_cap);
#else
    (void)json_buf;
    (void)buf_cap;
    return -1;
#endif
}

uint64_t n3k0_linux_graph_event_seq(void) {
#ifndef _WIN32
    return la_linux_graph_event_seq();
#else
    return 0u;
#endif
}

int n3k0_linux_set_default_source(const char *source_name) {
#ifndef _WIN32
    return la_linux_set_default_source(source_name);
#else
    (void)source_name;
    return -1;
#endif
}

int n3k0_linux_move_sink_input(uint32_t idx, const char *sink_name) {
#ifndef _WIN32
    return la_linux_move_sink_input(idx, sink_name);
#else
    (void)idx;
    (void)sink_name;
    return -1;
#endif
}

int n3k0_linux_move_source_output(uint32_t idx, const char *source_name) {
#ifndef _WIN32
    return la_linux_move_source_output(idx, source_name);
#else
    (void)idx;
    (void)source_name;
    return -1;
#endif
}

/* ------------------------------------------------------------------ */
/* Native In-Memory Sample Player (Windows WASAPI / Linux PW+PA)      */
/* ------------------------------------------------------------------ */
#ifdef _WIN32
typedef struct {
    pthread_mutex_t lock;
    int initialized;
    ma_context ctx;
    ma_device dev;
    float *pcm;
    size_t total;
    size_t start_frame;
    size_t cursor;      /* atomic */
    uint32_t gain_bits; /* atomic IEEE-754 float */
    int playing;              /* atomic */
    int drain_blocks;         /* atomic */
    ULONGLONG stopped_since;  /* protected by lock; grace window for default-device reroute */
} WinSamplePlayer;

static WinSamplePlayer g_win_sp = {.lock = PTHREAD_MUTEX_INITIALIZER};

static void win_sp_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)in;
    if (!out || frames == 0) return;
    float *dst = (float *)out;
    size_t cur = __atomic_load_n(&g_win_sp.cursor, __ATOMIC_ACQUIRE);
    size_t tot = g_win_sp.total;
    float gain = n3k0_load_f32_bits(&g_win_sp.gain_bits);
    if (!g_win_sp.pcm || cur >= tot || !__atomic_load_n(&g_win_sp.playing, __ATOMIC_ACQUIRE)) {
        memset(dst, 0, (size_t)frames * 2u * sizeof(float));
        if (cur >= tot) {
            int dr = __atomic_fetch_add(&g_win_sp.drain_blocks, 1, __ATOMIC_RELAXED) + 1;
            if (dr >= 3) __atomic_store_n(&g_win_sp.playing, 0, __ATOMIC_RELEASE);
        }
        return;
    }
    ma_uint32 i = 0;
    for (; i < frames && cur < tot; i++, cur++) {
        float s = g_win_sp.pcm[cur] * gain;
        size_t rel = cur >= g_win_sp.start_frame ? (cur - g_win_sp.start_frame) : 0u;
        if (rel < 64u) s *= (float)rel / 64.0f;
        if (tot - cur <= 64u) s *= (float)(tot - cur) / 64.0f;
        dst[2u * i] = s;
        dst[2u * i + 1u] = s;
    }
    if (i < frames) memset(dst + 2u * i, 0, (size_t)(frames - i) * 2u * sizeof(float));
    __atomic_store_n(&g_win_sp.cursor, cur, __ATOMIC_RELEASE);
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
#endif

int n3k0_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                         float gain, double start_frac) {
#ifdef _WIN32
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
                /* Never fall back to Windows' default speaker if it is a virtual cable (CABLE Input)! */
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
    n3k0_store_f32_bits(&g_win_sp.gain_bits, gain > 0.0f ? gain : 1.0f);
    __atomic_store_n(&g_win_sp.playing, 1, __ATOMIC_RELEASE);

    ma_device_config dc = ma_device_config_init(ma_device_type_playback);
    dc.playback.pDeviceID = target_id;
    dc.playback.format = ma_format_f32;
    dc.playback.channels = 2;
    dc.sampleRate = SAMPLE_RATE;
    dc.periodSizeInFrames = 512;
    dc.dataCallback = win_sp_cb;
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
#else
    return la_sample_play_f32(pcm, n_samples, device_name, gain, start_frac);
#endif
}

void n3k0_sample_stop(void) {
#ifdef _WIN32
    pthread_mutex_lock(&g_win_sp.lock);
    win_sp_stop_locked();
    pthread_mutex_unlock(&g_win_sp.lock);
#else
    la_sample_stop();
#endif
}

int n3k0_sample_is_playing(void) {
#ifdef _WIN32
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
#else
    return la_sample_is_playing();
#endif
}

double n3k0_sample_progress_frac(void) {
#ifdef _WIN32
    size_t tot = __atomic_load_n(&g_win_sp.total, __ATOMIC_ACQUIRE);
    if (tot == 0) return 0.0;
    size_t cur = __atomic_load_n(&g_win_sp.cursor, __ATOMIC_ACQUIRE);
    if (cur >= tot) return 1.0;
    return (double)cur / (double)tot;
#else
    return la_sample_progress_frac();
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

int n3k0_host_process_offline_ex(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const N3k0ScheduledParam *sched, int sched_count,
    const char *rvc_voice, const char *rvc_voice2, const char *rvc_vec,
    const char *rvc_fcpe, const char *rvc_index,
    int trim_latency, const volatile int *cancel_flag,
    N3k0OfflineStats *out_stats) {
    if (!in_f32 || !out_f32 || n_samples == 0 ||
        n_samples > (SIZE_MAX / sizeof(float)) - 65536u) return -1;
    if (out_stats) memset(out_stats, 0, sizeof(*out_stats));

    Params p = g_p_defaults;
    int dummy_rl = 0;
    if (param_keys && param_vals && param_count > 0) {
        for (int i = 0; i < param_count; i++) {
            if (param_keys[i]) apply_param_locked(&p, &dummy_rl, param_keys[i], param_vals[i]);
        }
    }
    Engine *e = (Engine *)calloc(1, sizeof(Engine));
    if (!e) return -2;
    if (engine_init_ex(e, &p, low_latency, f0_init, timbre_init, h12_init, conf_init,
                       rvc_voice, rvc_voice2, rvc_vec, rvc_fcpe, rvc_index) != 0) {
        free(e);
        return -3;
    }

    unsigned dn_lat = 0;
    if (p.denoise > 0.001) {
        dn_lat = (p.denoise_mode == 1 && __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE)) ? GT_LAT : DN_HOP;
    }
    int rvc_off_on = (p.rvc_enable && __atomic_load_n(&e->rvc.ready, __ATOMIC_ACQUIRE));
    unsigned base_lat = rvc_off_on ? (unsigned)e->rvc.latency_samples : e->latency;
    unsigned np_lat = (!rvc_off_on && __atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && p.neural_polish)
                          ? (unsigned)__atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE)
                          : 0;
    unsigned total_lat = base_lat + dn_lat + np_lat;
    if (n_samples > SIZE_MAX - (size_t)total_lat - (size_t)BLOCK_SIZE) {
        engine_free(e);
        free(e);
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
                if (sched[k].key) {
                    int rl = 0;
                    if (apply_param_locked(&e->iso_p, &rl, sched[k].key, sched[k].val)) {
                        if (rl) e->iso_relearn = 1;
                        e->iso_dirty = 1;
                    }
                }
                sched_done[k] = 1;
            }
        }
        for (size_t i = 0; i < BLOCK_SIZE; i++) {
            size_t idx = pos + i;
            blk_in[i] = (idx < n_samples) ? in_f32[idx] : 0.0f;
        }
        engine_process(e, blk_in, blk_out);
        for (size_t i = 0; i < BLOCK_SIZE; i++) {
            size_t abs_i = pos + i;
            if (abs_i >= skip && out_written < n_samples) {
                out_f32[out_written++] = blk_out[i];
            }
        }
        blocks++;
        if (out_stats && (blocks % 24 == 0)) {
            int rvc_cur = e->rvc_active_last && e->rvc.mix > 0.5;
            unsigned np_cur = (!rvc_cur && __atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && e->np.mix > 0.5)
                                  ? (unsigned)__atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE)
                                  : 0;
            unsigned cur_lat = (rvc_cur ? (unsigned)e->rvc.latency_samples : e->latency) +
                               (e->gtcrn.active ? GT_LAT : (e->dn.active ? DN_HOP : 0)) + np_cur;
            record_latency_seen(out_stats, cur_lat);
        }
    }
    while (out_written < n_samples) out_f32[out_written++] = 0.0f;

    if (out_stats) {
        int rvc_fin = e->rvc_active_last && e->rvc.mix > 0.5;
        unsigned np_fin_lat = (!rvc_fin && __atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && e->np.mix > 0.5)
                                  ? (unsigned)__atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE)
                                  : 0;
        unsigned fin_lat = (rvc_fin ? (unsigned)e->rvc.latency_samples : e->latency) +
                           (e->gtcrn.active ? GT_LAT : (e->dn.active ? DN_HOP : 0)) + np_fin_lat;
        record_latency_seen(out_stats, fin_lat);
        out_stats->f0_est = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0;
        out_stats->timbre = e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0;
        out_stats->shift_st = e->cur_st;
        out_stats->formant = e->formant_cur;
        out_stats->noise_db = e->noise_db;
        out_stats->gthr_db = e->gate_thr_db;
        out_stats->lvl_gain_db = e->lvl_gain_db;
        out_stats->sf_voiced = e->backend == BK_CEP ? (double)e->cep.voiced_frames / (e->cep.frames + 1)
                                                    : (double)e->sf.voiced_frames / (e->sf.frames + 1);
        out_stats->sf_fric = e->backend == BK_CEP ? (double)e->cep.fric_frames / (e->cep.frames + 1)
                                                  : (double)e->sf.fric_frames / (e->sf.frames + 1);
        out_stats->h12_ema = e->backend == BK_CEP ? e->cep.h12_ema : e->sf.h12_ema;
        out_stats->h1_boost_db = e->backend == BK_CEP ? e->cep.h1_boost_db : e->sf.h1_boost_db;
        out_stats->ps_voiced = (double)e->ps.voiced_frames / (e->ps.frames + 1);
        out_stats->rvc_ms = 0.1 * (double)__atomic_load_n(&e->rvc.last_ms_x10, __ATOMIC_ACQUIRE);
        out_stats->last_f1 = e->tt.last_f1;
        out_stats->last_f2 = e->tt.last_f2;
        out_stats->underflows_dry = e->dry.underflows;
        out_stats->ps_underflows = e->ps.underflows;
        out_stats->final_latency_samples = fin_lat;
        out_stats->backend = rvc_fin ? 2 : (e->backend == BK_PSOLA ? 1 : 0);
        out_stats->ps_lat = e->ps.lat;
        out_stats->vbins = e->tt.n_vbins;
        out_stats->spk_sw = e->spk_sw_count;
        out_stats->np_ready = __atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) ? 1 : 0;
        out_stats->gtcrn_ready = __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE) ? 1 : 0;
        out_stats->rvc_ready = __atomic_load_n(&e->rvc.ready, __ATOMIC_ACQUIRE) ? 1 : 0;
        out_stats->rvc_sr = __atomic_load_n(&e->rvc.sr_pub, __ATOMIC_ACQUIRE);
    }

    engine_free(e);
    free(e);
    return cancelled ? -4 : 0;
}

int n3k0_host_process_offline_f32(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const char *rvc_voice, const char *rvc_voice2, const char *rvc_vec,
    const char *rvc_fcpe, const char *rvc_index,
    unsigned *out_latency_samples) {
    N3k0OfflineStats st;
    int rc = n3k0_host_process_offline_ex(
        in_f32, out_f32, n_samples, low_latency, f0_init, timbre_init, h12_init, conf_init,
        param_keys, param_vals, param_count, NULL, 0,
        rvc_voice, rvc_voice2, rvc_vec, rvc_fcpe, rvc_index,
        1, NULL, &st);
    if (out_latency_samples) *out_latency_samples = (unsigned)st.initial_latency_samples;
    return rc;
}

/* Cross-platform in-process GTCRN async-load mid-stream transition regression test.
 * Verifies that when GTCRN finishes loading asynchronously mid-stream (switching from
 * Bark DSP fallback to GTCRN without user action), zero-sample dropout runs stay < 64 samples. */
int n3k0_host_test_gtcrn_async_zero_gap(int *out_max_zero_run, int *out_active) {
    if (out_max_zero_run) *out_max_zero_run = 0;
    if (out_active) *out_active = 0;

    Params p = g_p_defaults;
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

    Engine *e = (Engine *)calloc(1, sizeof(Engine));
    if (!e) return -2;
    if (engine_init_ex(e, &p, 0, 0.0, 0.0, NAN, NAN, NULL, NULL, NULL, NULL, NULL) != 0) {
        free(e);
        return -3;
    }
    if (!__atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE)) {
        engine_free(e);
        free(e);
        return 1; /* ORT or gtcrn_simple.onnx unavailable */
    }

    /* Simulate live startup where GTCRN is still loading asynchronously: hide availability initially */
    __atomic_store_n(&e->gtcrn.available, 0, __ATOMIC_RELEASE);
    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    int max_zero = 0, cur_zero = 0;
    const double sr = (double)SAMPLE_RATE;
    size_t sample_idx = 0;

    for (int blk = 0; blk < 180; blk++) {
        if (blk == 60) {
            /* Mid-stream async load completion! */
            __atomic_store_n(&e->gtcrn.available, 1, __ATOMIC_RELEASE);
        }
        for (int i = 0; i < BLOCK_SIZE; i++) {
            double t = (double)(sample_idx++) / sr;
            in[i] = (float)(0.25 * sin(2.0 * M_PI * 220.0 * t) + 0.12 * sin(2.0 * M_PI * 440.0 * t));
        }
        engine_process(e, in, out);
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

    int active = e->gtcrn.active ? 1 : 0;
    engine_free(e);
    free(e);
    if (out_max_zero_run) *out_max_zero_run = max_zero;
    if (out_active) *out_active = active;
    return 0;
}

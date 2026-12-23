/* ------------------------------------------------------------------ */
/* N3K0 In-Process Engine Host API Implementation (v4.0)               */
/* Compiles voicechanger_engine.c without main() and exposes direct    */
/* C FFI lifecycle, lock-free telemetry, WAV recording & offline DSP.  */
/* ------------------------------------------------------------------ */
#define N3K0_ENGINE_NO_MAIN 1
#include "../voicechanger_engine.c"
#include "n3k0_engine_api.h"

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

    pthread_mutex_t tel_lock;
    uint64_t pub_counter;
    N3k0FullTelemetry tel_snap;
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

static void host_publish_telemetry(N3k0Host *h, Engine *e) {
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
    pthread_mutex_lock(&g_lock);
    int np_en = g_p.neural_polish;
    double dn_s = g_p.denoise;
    int dn_mode = g_p.denoise_mode;
    int spec_en = g_p.spec_enable;
    int rvc_en = g_p.rvc_enable;
    pthread_mutex_unlock(&g_lock);

    double dn_lat_ms = 0.0;
    double dn_att_db = 0.0;
    if (dn_s > 0.001) {
        if (dn_mode == 1 && __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE)) {
            dn_lat_ms = 1000.0 * GT_LAT / SAMPLE_RATE;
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

    pthread_mutex_lock(&h->tel_lock);
    h->tel_snap = snap;
    pthread_mutex_unlock(&h->tel_lock);

    e->m_in_sq = e->m_in_peak = e->m_out_sq = e->m_peak = 0.0;
    e->m_blocks = 0;
}

static void *n3k0_live_thread(void *arg) {
    N3k0Host *h = (N3k0Host *)arg;
    const char *in_dev = h->in_dev;
    const char *out_dev = h->out_dev;
    const char *mon_dev = h->mon_dev[0] ? h->mon_dev : NULL;
    int low_latency = h->low_latency;
    int echo_cancel = h->echo_cancel;
    int rc = 0;

    if (mon_dev && !strcmp(mon_dev, out_dev)) {
        host_emit(h, N3K0_EV_WARN, "ignoring monitor device matching virtual output (would double audio)");
        mon_dev = NULL;
    }

#ifdef _WIN32
    WinMmcss mmcss;
    win_mmcss_begin(&mmcss);

    ma_context ctx;
    ma_backend backends[] = {ma_backend_wasapi};
    if (ma_context_init(backends, 1, NULL, &ctx) != MA_SUCCESS) {
        host_emit(h, N3K0_EV_ERROR, "cannot initialize WASAPI context");
        win_mmcss_end(&mmcss);
        rc = 1;
        goto done_exit;
    }
    ma_device_info *play = NULL, *cap = NULL;
    ma_uint32 nplay = 0, ncap = 0;
    if (ma_context_get_devices(&ctx, &play, &nplay, &cap, &ncap) != MA_SUCCESS) {
        host_emit(h, N3K0_EV_ERROR, "cannot enumerate WASAPI devices");
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        rc = 1;
        goto done_exit;
    }
    const ma_device_id *in_id = win_find_device(cap, ncap, in_dev);
    if (!in_id) {
        char msg[640];
        snprintf(msg, sizeof(msg), "microphone not found: %s", in_dev);
        host_emit(h, N3K0_EV_ERROR, msg);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        rc = 2;
        goto done_exit;
    }
    const ma_device_id *out_id = win_find_device(play, nplay, out_dev);
    if (!out_id) {
        char msg[640];
        snprintf(msg, sizeof(msg), "virtual output not found: %s (install VB-Cable)", out_dev);
        host_emit(h, N3K0_EV_ERROR, msg);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        rc = 3;
        goto done_exit;
    }
    const ma_device_id *mon_id = (mon_dev && mon_dev[0]) ? win_find_device(play, nplay, mon_dev) : NULL;
    if (mon_dev && mon_dev[0] && !mon_id) {
        char msg[640];
        snprintf(msg, sizeof(msg), "monitor device not found: %s", mon_dev);
        host_emit(h, N3K0_EV_WARN, msg);
    }

    Engine *e = (Engine *)calloc(1, sizeof(Engine));
    if (!e || engine_init(e, low_latency, h->f0_init, h->timbre_init, h->h12_init, h->conf_init) != 0) {
        free(e);
        host_emit(h, N3K0_EV_ERROR, "cannot initialise DSP engine");
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        rc = 4;
        goto done_exit;
    }

    ma_device dev_in, dev_out, dev_mon, dev_loop;
    int has_mon = 0, has_loop = 0;
#ifdef N3K0_HAVE_AEC
    AecState *aec = NULL;
#endif

    ma_device_config c_in = ma_device_config_init(ma_device_type_capture);
    c_in.capture.pDeviceID = in_id;
    c_in.capture.format = ma_format_f32;
    c_in.capture.channels = 1;
    c_in.sampleRate = SAMPLE_RATE;
    c_in.periodSizeInFrames = BLOCK_SIZE;
    c_in.dataCallback = win_cap_cb;
    if (ma_device_init(&ctx, &c_in, &dev_in) != MA_SUCCESS) {
        char msg[640];
        snprintf(msg, sizeof(msg), "cannot open microphone '%s'", in_dev);
        host_emit(h, N3K0_EV_ERROR, msg);
        engine_free(e);
        free(e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        rc = 2;
        goto done_exit;
    }

    ma_device_config c_out = ma_device_config_init(ma_device_type_playback);
    c_out.playback.pDeviceID = out_id;
    c_out.playback.format = ma_format_f32;
    c_out.playback.channels = 2;
    c_out.sampleRate = SAMPLE_RATE;
    c_out.periodSizeInFrames = BLOCK_SIZE;
    c_out.dataCallback = win_out_cb;
    if (ma_device_init(&ctx, &c_out, &dev_out) != MA_SUCCESS) {
        char msg[640];
        snprintf(msg, sizeof(msg), "cannot open virtual output '%s'", out_dev);
        host_emit(h, N3K0_EV_ERROR, msg);
        ma_device_uninit(&dev_in);
        engine_free(e);
        free(e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        rc = 3;
        goto done_exit;
    }

    if (mon_id) {
        ma_device_config c_mon = ma_device_config_init(ma_device_type_playback);
        c_mon.playback.pDeviceID = mon_id;
        c_mon.playback.format = ma_format_f32;
        c_mon.playback.channels = 2;
        c_mon.sampleRate = SAMPLE_RATE;
        c_mon.periodSizeInFrames = BLOCK_SIZE;
        c_mon.dataCallback = win_mon_cb;
        if (ma_device_init(&ctx, &c_mon, &dev_mon) == MA_SUCCESS) has_mon = 1;
        else host_emit(h, N3K0_EV_WARN, "monitor device unavailable");
    }

    if (echo_cancel) {
#ifdef N3K0_HAVE_AEC
        aec = aec_new(SAMPLE_RATE);
        if (aec) {
            ma_device_config c_loop = ma_device_config_init(ma_device_type_loopback);
            c_loop.capture.pDeviceID = NULL;
            c_loop.capture.format = ma_format_f32;
            c_loop.capture.channels = 1;
            c_loop.sampleRate = SAMPLE_RATE;
            c_loop.periodSizeInFrames = BLOCK_SIZE;
            c_loop.dataCallback = win_loop_cb;
            if (ma_device_init(&ctx, &c_loop, &dev_loop) == MA_SUCCESS) {
                has_loop = 1;
            } else {
                host_emit(h, N3K0_EV_WARN, "echo cancellation loopback unavailable");
                aec_free(aec);
                aec = NULL;
            }
        } else {
            host_emit(h, N3K0_EV_WARN, "echo cancellation init failed");
        }
#else
        host_emit(h, N3K0_EV_WARN, "echo cancellation was not compiled into this build");
#endif
    }

    HANDLE ev_init = CreateEventW(NULL, FALSE, FALSE, NULL);
    pthread_mutex_lock(&g_wake_lock);
    __atomic_store_n(&g_in_wake_ev, ev_init, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_wake_lock);
    rt_ring_init(&g_in_ring, 512.0);
    rt_ring_init(&g_out_ring, (double)(BLOCK_SIZE * 3));
    rt_ring_init(&g_mon_ring, (double)(BLOCK_SIZE * 3));
    __atomic_store_n(&g_win_mon_enabled, 0, __ATOMIC_RELEASE);
#ifdef N3K0_HAVE_AEC
    rt_ring_init(&g_aec_ref, 512.0);
#endif
    rt_ring_push_zeros(&g_out_ring, BLOCK_SIZE * 3, 6144u);
    rt_ring_push_zeros(&g_mon_ring, BLOCK_SIZE * 3, 6144u);
    if (ma_device_start(&dev_in) != MA_SUCCESS || ma_device_start(&dev_out) != MA_SUCCESS) {
        host_emit(h, N3K0_EV_ERROR, "failed to start audio streams");
        if (has_loop) ma_device_uninit(&dev_loop);
#ifdef N3K0_HAVE_AEC
        if (aec) aec_free(aec);
#endif
        if (has_mon) ma_device_uninit(&dev_mon);
        ma_device_uninit(&dev_out);
        ma_device_uninit(&dev_in);
        pthread_mutex_lock(&g_wake_lock);
        HANDLE ev_cl = __atomic_load_n(&g_in_wake_ev, __ATOMIC_RELAXED);
        __atomic_store_n(&g_in_wake_ev, NULL, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&g_wake_lock);
        if (ev_cl) CloseHandle(ev_cl);
        engine_free(e);
        free(e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        rc = 5;
        goto done_exit;
    }
    if (has_mon && ma_device_start(&dev_mon) != MA_SUCCESS) {
        host_emit(h, N3K0_EV_WARN, "monitor device failed to start");
        ma_device_uninit(&dev_mon);
        has_mon = 0;
    }
    if (has_loop && ma_device_start(&dev_loop) != MA_SUCCESS) {
        host_emit(h, N3K0_EV_WARN, "echo cancellation loopback failed to start");
        ma_device_uninit(&dev_loop);
        has_loop = 0;
#ifdef N3K0_HAVE_AEC
        if (aec) { aec_free(aec); aec = NULL; }
#endif
    }

    e->extra_lat_ms = has_loop ? 10.0 : 0.0;
    pthread_mutex_lock(&g_lock);
    int np_init_en = g_p.neural_polish;
    double dn_init = g_p.denoise;
    int dnm_init = g_p.denoise_mode;
    pthread_mutex_unlock(&g_lock);
    double np_ready_ms = (__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && np_init_en)
                             ? (1000.0 * __atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                             : 0.0;
    double dn_ready_ms =
        (dn_init > 0.001)
            ? (1000.0 *
               ((dnm_init == 1 && __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE)) ? GT_LAT : DN_HOP) /
               SAMPLE_RATE)
            : 0.0;
    double lat_ms = 1000.0 * (e->latency + 3 * BLOCK_SIZE) / SAMPLE_RATE + e->extra_lat_ms + np_ready_ms + dn_ready_ms;
    {
        char ready_msg[128];
        snprintf(ready_msg, sizeof(ready_msg), "latency_ms=%.0f mode=%s aec=%d backend=wasapi",
                 lat_ms, low_latency ? "short" : "standard", has_loop);
        host_emit(h, N3K0_EV_READY, ready_msg);
    }

    float in[BLOCK_SIZE], out[BLOCK_SIZE], ref[BLOCK_SIZE];
    double win_io_ema = (double)(BLOCK_SIZE * 3);
    int prev_mon_on = 0;
#ifdef N3K0_HAVE_AEC
    int aec_idle_blocks = 0;
#endif
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
        if (rt_ring_count(&g_in_ring) < BLOCK_SIZE) {
            HANDLE ev_w = __atomic_load_n(&g_in_wake_ev, __ATOMIC_ACQUIRE);
            if (ev_w) WaitForSingleObject(ev_w, 50);
            else Sleep(2);
        }
        if (!__atomic_load_n(&g_running, __ATOMIC_ACQUIRE) || rt_ring_count(&g_in_ring) < BLOCK_SIZE) continue;
        if (rt_ring_pop_cap(&g_in_ring, in, BLOCK_SIZE, 512u, 1280u, (!e->det_open && e->byp < 0.01)) < BLOCK_SIZE) continue;

#ifdef N3K0_HAVE_AEC
        if (aec && has_loop) {
            int est_ms = (int)((rt_ring_count(&g_in_ring) + rt_ring_count(&g_aec_ref)) * 1000 / SAMPLE_RATE) + 16;
            aec_set_delay_ms(aec, est_ms);
            if (rt_ring_count(&g_aec_ref) >= BLOCK_SIZE) {
                unsigned rn = rt_ring_pop_raw(&g_aec_ref, ref, BLOCK_SIZE, 2048u, 512u);
                if (rn > 0u) aec_render(aec, ref, (int)rn);
                aec_idle_blocks = 0;
            } else if (++aec_idle_blocks >= 6) {
                unsigned rn = rt_ring_pop_raw(&g_aec_ref, ref, BLOCK_SIZE, 2048u, 512u);
                if (rn < BLOCK_SIZE) memset(ref + rn, 0, sizeof(float) * (BLOCK_SIZE - rn));
                aec_render(aec, ref, BLOCK_SIZE);
            }
            aec_process(aec, in, BLOCK_SIZE);
        }
#else
        (void)ref;
#endif
        engine_process(e, in, out);
        rt_ring_push(&g_out_ring, out, BLOCK_SIZE, 6144u);
        int mon_on;
        float mon_gain;
        pthread_mutex_lock(&g_lock);
        mon_on = g_p.mon_enable;
        mon_gain = (float)pow(10.0, g_p.mon_gain_db / 20.0);
        pthread_mutex_unlock(&g_lock);
        win_store_f32(&g_win_mon_gain_bits, mon_gain);
        if (mon_on && has_mon) {
            if (!prev_mon_on) {
                unsigned cur_mon = rt_ring_count(&g_mon_ring);
                if (cur_mon < (unsigned)(BLOCK_SIZE * 3))
                    rt_ring_push_zeros(&g_mon_ring, (unsigned)(BLOCK_SIZE * 3) - cur_mon, 6144u);
            }
            __atomic_store_n(&g_win_mon_enabled, 1, __ATOMIC_RELEASE);
            rt_ring_push(&g_mon_ring, out, BLOCK_SIZE, 6144u);
        } else {
            __atomic_store_n(&g_win_mon_enabled, 0, __ATOMIC_RELEASE);
        }
        prev_mon_on = (mon_on && has_mon);
        double cur_fill = (double)(rt_ring_count(&g_in_ring) + rt_ring_count(&g_out_ring));
        win_io_ema += 0.04 * (cur_fill - win_io_ema);
        e->io_lat_samples = win_io_ema;
        e->io_xruns = __atomic_load_n(&g_in_ring.recoveries, __ATOMIC_RELAXED) +
                      __atomic_load_n(&g_in_ring.producer_drops, __ATOMIC_RELAXED) +
                      __atomic_load_n(&g_out_ring.recoveries, __ATOMIC_RELAXED) +
                      __atomic_load_n(&g_out_ring.producer_drops, __ATOMIC_RELAXED) +
                      __atomic_load_n(&g_out_ring.underruns, __ATOMIC_RELAXED);
        wav_write_pair(out, e->dry_aligned, BLOCK_SIZE);
        host_publish_telemetry(h, e);
    }

    wav_stop_all();
    __atomic_store_n(&g_win_mon_enabled, 0, __ATOMIC_RELEASE);
    if (has_loop) ma_device_uninit(&dev_loop);
#ifdef N3K0_HAVE_AEC
    if (aec) aec_free(aec);
#endif
    if (has_mon) ma_device_uninit(&dev_mon);
    ma_device_uninit(&dev_out);
    ma_device_uninit(&dev_in);
    pthread_mutex_lock(&g_wake_lock);
    HANDLE ev_done = __atomic_load_n(&g_in_wake_ev, __ATOMIC_RELAXED);
    __atomic_store_n(&g_in_wake_ev, NULL, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_wake_lock);
    if (ev_done) CloseHandle(ev_done);
    engine_free(e);
    free(e);
    ma_context_uninit(&ctx);
    win_mmcss_end(&mmcss);
#else
    if (!strcmp(in_dev, "N3K0_VoiceChanger_Mic") || !strcmp(in_dev, "N3K0_VoiceChanger_Sink") ||
        !strcmp(in_dev, "N3K0_VoiceChanger_Sink.monitor") || !strcmp(in_dev, out_dev)) {
        host_emit(h, N3K0_EV_ERROR, "refusing to capture own virtual device (would cause feedback loop)");
        rc = 2;
        goto done_exit;
    }
    {
        char out_mon[560];
        snprintf(out_mon, sizeof(out_mon), "%.500s.monitor", out_dev);
        if (!strcmp(in_dev, out_mon)) {
            host_emit(h, N3K0_EV_ERROR, "refusing to capture own virtual device (would cause feedback loop)");
            rc = 2;
            goto done_exit;
        }
        char vp[64];
        la_sanitize_virtual_prefix(vp, sizeof(vp));
        if (vp[0]) {
            char v_mic[128], v_sink[128], v_mon[140];
            snprintf(v_mic, sizeof(v_mic), "%s_Mic", vp);
            snprintf(v_sink, sizeof(v_sink), "%s_Sink", vp);
            snprintf(v_mon, sizeof(v_mon), "%s_Sink.monitor", vp);
            if (!strcmp(in_dev, v_mic) || !strcmp(in_dev, v_sink) || !strcmp(in_dev, v_mon)) {
                host_emit(h, N3K0_EV_ERROR, "refusing to capture own virtual device (would cause feedback loop)");
                rc = 2;
                goto done_exit;
            }
            if (mon_dev && (!strcmp(mon_dev, v_sink) || !strcmp(mon_dev, "N3K0_VoiceChanger_Sink"))) {
                host_emit(h, N3K0_EV_WARN, "ignoring monitor device targeting virtual sink");
                mon_dev = NULL;
            }
        } else if (mon_dev && !strcmp(mon_dev, "N3K0_VoiceChanger_Sink")) {
            host_emit(h, N3K0_EV_WARN, "ignoring monitor device targeting virtual sink");
            mon_dev = NULL;
        }
    }

    Engine *e = (Engine *)calloc(1, sizeof(Engine));
    if (!e || engine_init(e, low_latency, h->f0_init, h->timbre_init, h->h12_init, h->conf_init) != 0) {
        free(e);
        host_emit(h, N3K0_EV_ERROR, "cannot initialise DSP engine");
        rc = 4;
        goto done_exit;
    }

    LinuxAudio *la = (LinuxAudio *)calloc(1, sizeof(LinuxAudio));
    if (!la) {
        engine_free(e);
        free(e);
        host_emit(h, N3K0_EV_ERROR, "out of memory allocating LinuxAudio");
        rc = 4;
        goto done_exit;
    }
    int la_rc = linux_audio_open(la, in_dev, out_dev, mon_dev, low_latency, echo_cancel);
    if (la_rc != 0) {
        host_emit(h, N3K0_EV_ERROR, la->err_msg[0] ? la->err_msg : "could not open PipeWire/PulseAudio streams");
        free(la);
        engine_free(e);
        free(e);
        rc = la_rc;
        goto done_exit;
    }
    pthread_mutex_lock(&g_wake_lock);
    __atomic_store_n(&g_la_active, la, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_wake_lock);
    if (echo_cancel) e->extra_lat_ms = 10.0;
    e->io_lat_samples = linux_audio_io_lat_samples(la);

    pthread_mutex_lock(&g_lock);
    int np_init_en = g_p.neural_polish;
    double dn_init = g_p.denoise;
    int dn_mode_init = g_p.denoise_mode;
    pthread_mutex_unlock(&g_lock);
    double np_ready_ms = (__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && np_init_en)
                             ? (1000.0 * __atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                             : 0.0;
    double dn_ready_ms = 0.0;
    if (dn_init > 0.001) {
        dn_ready_ms = (dn_mode_init == 1 && __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE))
                          ? (1000.0 * GT_LAT / SAMPLE_RATE)
                          : (1000.0 * DN_HOP / SAMPLE_RATE);
    }
    double lat_ms = 1000.0 * ((double)e->latency + e->io_lat_samples) / SAMPLE_RATE + e->extra_lat_ms + np_ready_ms + dn_ready_ms;
    {
        char ready_msg[160];
        snprintf(ready_msg, sizeof(ready_msg), "latency_ms=%.0f mode=%s backend=%s",
                 lat_ms, low_latency ? "short" : "standard",
                 la->backend == LA_PIPEWIRE ? "pipewire" : "pulse-async");
        host_emit(h, N3K0_EV_READY, ready_msg);
    }

    n3k0_linux_boost_dsp_thread();

    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
        int wrc = linux_audio_wait_block(la, in, (!e->det_open && e->byp < 0.01), &g_running);
        if (wrc != 0) {
            if (wrc < 0 && __atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
                host_emit(h, N3K0_EV_ERROR,
                          wrc == -5 ? "microphone disconnected or read failed"
                                    : "virtual output disconnected or write failed");
                rc = -wrc;
            }
            break;
        }
        engine_process(e, in, out);
        int mon_on;
        float mon_gain;
        pthread_mutex_lock(&g_lock);
        mon_on = g_p.mon_enable;
        mon_gain = (float)pow(10.0, g_p.mon_gain_db / 20.0);
        pthread_mutex_unlock(&g_lock);
        linux_audio_push_out(la, out, mon_on, mon_gain);
        e->io_lat_samples = linux_audio_io_lat_samples(la);
        e->io_xruns = linux_audio_xruns(la);
        wav_write_pair(out, e->dry_aligned, BLOCK_SIZE);
        host_publish_telemetry(h, e);
    }

    wav_stop_all();
    engine_free(e);
    free(e);
    /* Synchronize with any concurrent wake_all() before closing wake_fd and freeing la */
    pthread_mutex_lock(&g_wake_lock);
    __atomic_store_n(&g_la_active, NULL, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_wake_lock);
    linux_audio_close(la);
    free(la);
#endif

done_exit:
    __atomic_store_n(&h->alive, 0, __ATOMIC_RELEASE);
    {
        char code_buf[32];
        snprintf(code_buf, sizeof(code_buf), "%d", rc);
        host_emit(h, N3K0_EV_EXITED, code_buf);
    }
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
    pthread_mutex_init(&h->tel_lock, NULL);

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
    if (cfg->rvc_voice && cfg->rvc_voice[0] && cfg->rvc_vec && cfg->rvc_vec[0]) {
        snprintf(g_rvc_voice, sizeof(g_rvc_voice), "%s", cfg->rvc_voice);
        snprintf(g_rvc_voice2, sizeof(g_rvc_voice2), "%s", cfg->rvc_voice2 ? cfg->rvc_voice2 : "");
        snprintf(g_rvc_vec, sizeof(g_rvc_vec), "%s", cfg->rvc_vec);
        snprintf(g_rvc_fcpe, sizeof(g_rvc_fcpe), "%s", cfg->rvc_fcpe ? cfg->rvc_fcpe : "");
        snprintf(g_rvc_index, sizeof(g_rvc_index), "%s", cfg->rvc_index ? cfg->rvc_index : "");
        g_rvc_cmd = 1;
    }
    pthread_mutex_unlock(&g_lock);

    __atomic_store_n(&g_running, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&h->alive, 1, __ATOMIC_RELEASE);
    if (pthread_create(&h->th, NULL, n3k0_live_thread, h) != 0) {
        __atomic_store_n(&h->alive, 0, __ATOMIC_RELEASE);
        pthread_mutex_destroy(&h->tel_lock);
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
    pthread_mutex_destroy(&h->tel_lock);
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
    if (applied > 0) g_dirty = 1;
    pthread_mutex_unlock(&g_lock);
    return applied;
}

void n3k0_host_relearn(N3k0Host *h) {
    if (!h) return;
    pthread_mutex_lock(&g_lock);
    g_relearn = 1;
    g_dirty = 1;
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
    pthread_mutex_unlock(&g_lock);
}

void n3k0_host_rvc_unload(N3k0Host *h) {
    if (!h) return;
    pthread_mutex_lock(&g_lock);
    g_rvc_cmd = 2;
    pthread_mutex_unlock(&g_lock);
}

int n3k0_host_poll_telemetry(N3k0Host *h, N3k0FullTelemetry *out) {
    if (!h || !out) return 0;
    uint64_t prev_seq = out->seq;
    pthread_mutex_lock(&h->tel_lock);
    N3k0FullTelemetry snap = h->tel_snap;
    pthread_mutex_unlock(&h->tel_lock);
    if (snap.seq == 0 || snap.seq == prev_seq) return 0;
    *out = snap;
    return 1;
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

int n3k0_host_process_offline_f32(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const char *rvc_voice, const char *rvc_voice2, const char *rvc_vec,
    const char *rvc_fcpe, const char *rvc_index,
    unsigned *out_latency_samples) {
    if (!in_f32 || !out_f32 || n_samples == 0 ||
        n_samples > (SIZE_MAX / sizeof(float)) - 65536u) return -1;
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
    if (out_latency_samples) *out_latency_samples = total_lat;

    /* Process input + flush latency tail so output is exact sample-aligned with input */
    float blk_in[BLOCK_SIZE], blk_out[BLOCK_SIZE];
    size_t total_in = n_samples + (size_t)total_lat;
    size_t out_written = 0;
    for (size_t pos = 0; pos < total_in; pos += BLOCK_SIZE) {
        for (size_t i = 0; i < BLOCK_SIZE; i++) {
            size_t idx = pos + i;
            blk_in[i] = (idx < n_samples) ? in_f32[idx] : 0.0f;
        }
        engine_process(e, blk_in, blk_out);
        for (size_t i = 0; i < BLOCK_SIZE; i++) {
            size_t abs_i = pos + i;
            if (abs_i >= (size_t)total_lat && out_written < n_samples) {
                out_f32[out_written++] = blk_out[i];
            }
        }
    }
    while (out_written < n_samples) out_f32[out_written++] = 0.0f;
    engine_free(e);
    free(e);
    return 0;
}

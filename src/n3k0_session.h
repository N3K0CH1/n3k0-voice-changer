/* ------------------------------------------------------------------ */
/* Shared Live Audio Session Runner (Windows WASAPI+AEC3 & Linux PW/PA)*/
/* Deduplicates live audio startup, RT loop, AEC, monitor & teardown   */
/* between standalone CLI `voicechanger_engine.c` and in-process FFI   */
/* `src/n3k0_engine_api.c` so fixes never drift between frontends.     */
/* ------------------------------------------------------------------ */
#ifndef N3K0_SESSION_H
#define N3K0_SESSION_H

#ifndef N3K0_ENGINE_AS_LIB

enum {
    N3K0_SESS_READY = 1,
    N3K0_SESS_WARN  = 2,
    N3K0_SESS_ERROR = 3
};

typedef void (*N3k0SessEventFn)(int kind, const char *msg, void *user);
typedef void (*N3k0SessMeterFn)(Engine *e, void *user);

typedef struct {
    const char *in_dev;
    const char *out_dev;
    const char *mon_dev;
    int low_latency;
    int echo_cancel;
    double f0_init;
    double timbre_init;
    double h12_init;
    double conf_init;
    int spawn_stdin_thread;
    N3k0SessEventFn on_event;
    N3k0SessMeterFn on_meter;
    void *user;
} N3k0LiveSessionConfig;

static void n3k0_sess_emit(const N3k0LiveSessionConfig *cfg, int kind, const char *msg) {
    if (cfg && cfg->on_event) cfg->on_event(kind, msg ? msg : "", cfg->user);
}

static int n3k0_run_live_session(const N3k0LiveSessionConfig *cfg) {
    if (!cfg || !cfg->in_dev || !cfg->in_dev[0] || !cfg->out_dev || !cfg->out_dev[0]) return 1;
    const char *in_dev = cfg->in_dev;
    const char *out_dev = cfg->out_dev;
    const char *mon_dev = (cfg->mon_dev && cfg->mon_dev[0]) ? cfg->mon_dev : NULL;
    int low_latency = cfg->low_latency ? 1 : 0;
    int echo_cancel = cfg->echo_cancel ? 1 : 0;
    int rc = 0;

    if (mon_dev && !strcmp(mon_dev, out_dev)) {
        n3k0_sess_emit(cfg, N3K0_SESS_WARN,
                       "ignoring monitor device matching virtual output (would double audio)");
        mon_dev = NULL;
    }

#ifdef _WIN32
    WinMmcss mmcss;
    win_mmcss_begin(&mmcss);

    ma_context ctx;
    ma_backend backends[] = {ma_backend_wasapi};
    if (ma_context_init(backends, 1, NULL, &ctx) != MA_SUCCESS) {
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "cannot initialize WASAPI context");
        win_mmcss_end(&mmcss);
        return 1;
    }
    ma_device_info *play = NULL, *cap = NULL;
    ma_uint32 nplay = 0, ncap = 0;
    if (ma_context_get_devices(&ctx, &play, &nplay, &cap, &ncap) != MA_SUCCESS) {
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "cannot enumerate WASAPI devices");
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 1;
    }
    if (win_is_virtual_cap_name(in_dev)) {
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR,
                       "refusing to capture virtual microphone (would cause feedback loop)");
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 2;
    }
    int in_rejected_virtual = 0;
    const ma_device_id *in_id = !strcmp(in_dev, "default")
        ? win_find_non_virtual_default_or_first(cap, ncap, win_is_virtual_cap_name)
        : win_find_device_filtered_ex(cap, ncap, in_dev, win_is_virtual_cap_name, &in_rejected_virtual);
    if (!in_id) {
        if (in_rejected_virtual) {
            n3k0_sess_emit(cfg, N3K0_SESS_ERROR,
                           "refusing to capture virtual microphone (would cause feedback loop)");
        } else {
            char msg[640];
            snprintf(msg, sizeof(msg), "microphone not found: %s", in_dev);
            n3k0_sess_emit(cfg, N3K0_SESS_ERROR, msg);
        }
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 2;
    }
    const ma_device_id *out_id = win_find_device(play, nplay, out_dev);
    if (!out_id) {
        char msg[640];
        snprintf(msg, sizeof(msg), "virtual output not found: %s (install VB-Cable)", out_dev);
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, msg);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 3;
    }
    const ma_device_id *mon_id = NULL;
    if (mon_dev) {
        if (!strcmp(mon_dev, "default")) {
            mon_id = win_find_non_virtual_default_or_first(play, nplay, win_is_virtual_play_name);
        } else {
            mon_id = win_find_device_filtered(play, nplay, mon_dev, win_is_virtual_play_name);
        }
        if (mon_id && memcmp(mon_id, out_id, sizeof(*out_id)) == 0) {
            n3k0_sess_emit(cfg, N3K0_SESS_WARN,
                           "ignoring monitor device matching virtual output (would double audio)");
            mon_id = NULL;
        } else if (!mon_id) {
            char msg[640];
            snprintf(msg, sizeof(msg), "monitor device not found: %s", mon_dev);
            n3k0_sess_emit(cfg, N3K0_SESS_WARN, msg);
        }
    }

    Engine *e = (Engine *)calloc(1, sizeof(Engine));
    if (!e || engine_init(e, low_latency, cfg->f0_init, cfg->timbre_init, cfg->h12_init, cfg->conf_init) != 0) {
        free(e);
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "cannot initialise DSP engine");
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 4;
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
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, msg);
        engine_free(e);
        free(e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 2;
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
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, msg);
        ma_device_uninit(&dev_in);
        engine_free(e);
        free(e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 3;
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
        else n3k0_sess_emit(cfg, N3K0_SESS_WARN, "monitor device unavailable");
    }

    if (echo_cancel) {
#ifdef N3K0_HAVE_AEC
        /* Pin loopback to a real non-virtual playback endpoint so we NEVER capture CABLE Input
           (which would feed our own transformed voice into AEC and cancel the speaker!). */
        const ma_device_id *loop_id = has_mon
            ? mon_id
            : win_find_non_virtual_default_or_first(play, nplay, win_is_virtual_play_name);
        if (loop_id && memcmp(loop_id, out_id, sizeof(*out_id)) == 0) loop_id = NULL;
        if (!loop_id) {
            n3k0_sess_emit(cfg, N3K0_SESS_WARN,
                           "no non-virtual speaker found for echo cancellation loopback");
        } else {
            aec = aec_new(SAMPLE_RATE);
            if (aec) {
                ma_device_config c_loop = ma_device_config_init(ma_device_type_loopback);
                c_loop.capture.pDeviceID = loop_id;
                c_loop.capture.format = ma_format_f32;
                c_loop.capture.channels = 1;
                c_loop.sampleRate = SAMPLE_RATE;
                c_loop.periodSizeInFrames = BLOCK_SIZE;
                c_loop.dataCallback = win_loop_cb;
                if (ma_device_init(&ctx, &c_loop, &dev_loop) == MA_SUCCESS) {
                    has_loop = 1;
                } else {
                    n3k0_sess_emit(cfg, N3K0_SESS_WARN, "echo cancellation loopback unavailable");
                    aec_free(aec);
                    aec = NULL;
                }
            } else {
                n3k0_sess_emit(cfg, N3K0_SESS_WARN, "echo cancellation init failed");
            }
        }
#else
        n3k0_sess_emit(cfg, N3K0_SESS_WARN, "echo cancellation was not compiled into this build");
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
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "failed to start audio streams");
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
        return 5;
    }
    if (has_mon && ma_device_start(&dev_mon) != MA_SUCCESS) {
        n3k0_sess_emit(cfg, N3K0_SESS_WARN, "monitor device failed to start");
        ma_device_uninit(&dev_mon);
        has_mon = 0;
    }
    if (has_loop && ma_device_start(&dev_loop) != MA_SUCCESS) {
        n3k0_sess_emit(cfg, N3K0_SESS_WARN, "echo cancellation loopback failed to start");
        ma_device_uninit(&dev_loop);
        has_loop = 0;
#ifdef N3K0_HAVE_AEC
        if (aec) { aec_free(aec); aec = NULL; }
#endif
    }

    e->extra_lat_ms = has_loop ? 10.0 : 0.0;
    int np_init_en = __atomic_load_n(&g_rt_np_en, __ATOMIC_ACQUIRE);
    double dn_init = (double)n3k0_load_f32_bits(&g_rt_dn_bits);
    int dnm_init = __atomic_load_n(&g_rt_dn_mode, __ATOMIC_ACQUIRE);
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
        n3k0_sess_emit(cfg, N3K0_SESS_READY, ready_msg);
    }

#ifndef N3K0_ENGINE_NO_MAIN
    pthread_t th_in;
    int th_in_ok = 0;
    if (cfg->spawn_stdin_thread) th_in_ok = (pthread_create(&th_in, NULL, stdin_thread, NULL) == 0);
#endif

    float in[BLOCK_SIZE], out[BLOCK_SIZE], ref[BLOCK_SIZE];
    double win_io_ema = (double)(BLOCK_SIZE * 3);
    int prev_mon_on = 0;
#ifdef N3K0_HAVE_AEC
    int aec_idle_blocks = 0;
    int loop_stopped_ticks = 0;
#endif
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
        if (!ma_device_is_started(&dev_in)) {
            n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "microphone disconnected or read failed");
            rc = 5;
            break;
        }
        if (!ma_device_is_started(&dev_out)) {
            n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "virtual output disconnected or write failed");
            rc = 6;
            break;
        }
#ifdef N3K0_HAVE_AEC
        if (has_loop && !ma_device_is_started(&dev_loop)) {
            if (++loop_stopped_ticks >= 25) {
                n3k0_sess_emit(cfg, N3K0_SESS_WARN,
                               "echo cancellation speaker loopback disconnected; continuing without AEC");
                ma_device_uninit(&dev_loop);
                has_loop = 0;
                e->extra_lat_ms = 0.0;
                if (aec) { aec_free(aec); aec = NULL; }
            }
        } else {
            loop_stopped_ticks = 0;
        }
#endif
        if (rt_ring_count(&g_in_ring) < BLOCK_SIZE) {
            HANDLE ev_w = __atomic_load_n(&g_in_wake_ev, __ATOMIC_ACQUIRE);
            if (ev_w) WaitForSingleObject(ev_w, 50);
            else Sleep(2);
        }
        if (!__atomic_load_n(&g_running, __ATOMIC_ACQUIRE) || rt_ring_count(&g_in_ring) < BLOCK_SIZE) continue;
        if (rt_ring_pop_cap(&g_in_ring, in, BLOCK_SIZE, 512u, 1280u, (!e->det_open && e->byp < 0.01)) < BLOCK_SIZE) continue;

#ifdef N3K0_HAVE_AEC
        if (aec && has_loop) {
            int in_ms = (int)(rt_ring_count(&g_in_ring) * 1000u / SAMPLE_RATE);
            int ref_ms = (int)(rt_ring_count(&g_aec_ref) * 1000u / SAMPLE_RATE);
            int est_ms = in_ms - ref_ms + 16;
            if (est_ms < 8) est_ms = 8;
            if (est_ms > 80) est_ms = 80;
            aec_set_delay_ms(aec, est_ms);
            if (rt_ring_count(&g_aec_ref) >= BLOCK_SIZE) {
                unsigned rn = rt_ring_pop_raw(&g_aec_ref, ref, BLOCK_SIZE, 1024u, 512u);
                if (rn > 0u) aec_render(aec, ref, (int)rn);
                aec_idle_blocks = 0;
            } else if (++aec_idle_blocks >= 6) {
                unsigned rn = rt_ring_pop_raw(&g_aec_ref, ref, BLOCK_SIZE, 1024u, 512u);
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
        /* Lock-free atomic monitor read (zero mutex lock and zero pow() on RT DSP thread) */
        int mon_on = __atomic_load_n(&g_rt_mon_enable, __ATOMIC_ACQUIRE);
        float mon_gain = n3k0_load_f32_bits(&g_rt_mon_gain_bits);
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
        if (cfg->on_meter) cfg->on_meter(e, cfg->user);
    }

#ifndef N3K0_ENGINE_NO_MAIN
    __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
    wake_all();
    if (th_in_ok) pthread_join(th_in, NULL);
    wav_shutdown_threads();
#else
    wav_stop_all();
#endif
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
    return rc;
#else
    if (!strcmp(in_dev, "N3K0_VoiceChanger_Mic") || !strcmp(in_dev, "N3K0_VoiceChanger_Sink") ||
        !strcmp(in_dev, "N3K0_VoiceChanger_Sink.monitor") || !strcmp(in_dev, out_dev)) {
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR,
                       "refusing to capture own virtual device (would cause feedback loop)");
        return 2;
    }
    {
        char out_mon[560];
        snprintf(out_mon, sizeof(out_mon), "%.500s.monitor", out_dev);
        if (!strcmp(in_dev, out_mon)) {
            n3k0_sess_emit(cfg, N3K0_SESS_ERROR,
                           "refusing to capture own virtual device (would cause feedback loop)");
            return 2;
        }
        char vp[64];
        la_sanitize_virtual_prefix(vp, sizeof(vp));
        if (vp[0]) {
            char v_mic[128], v_sink[128], v_mon[140];
            snprintf(v_mic, sizeof(v_mic), "%s_Mic", vp);
            snprintf(v_sink, sizeof(v_sink), "%s_Sink", vp);
            snprintf(v_mon, sizeof(v_mon), "%s_Sink.monitor", vp);
            if (!strcmp(in_dev, v_mic) || !strcmp(in_dev, v_sink) || !strcmp(in_dev, v_mon)) {
                n3k0_sess_emit(cfg, N3K0_SESS_ERROR,
                               "refusing to capture own virtual device (would cause feedback loop)");
                return 2;
            }
            if (mon_dev && (!strcmp(mon_dev, v_sink) || !strcmp(mon_dev, "N3K0_VoiceChanger_Sink"))) {
                n3k0_sess_emit(cfg, N3K0_SESS_WARN, "ignoring monitor device targeting virtual sink");
                mon_dev = NULL;
            }
        } else if (mon_dev && !strcmp(mon_dev, "N3K0_VoiceChanger_Sink")) {
            n3k0_sess_emit(cfg, N3K0_SESS_WARN, "ignoring monitor device targeting virtual sink");
            mon_dev = NULL;
        }
    }

    Engine *e = (Engine *)calloc(1, sizeof(Engine));
    if (!e || engine_init(e, low_latency, cfg->f0_init, cfg->timbre_init, cfg->h12_init, cfg->conf_init) != 0) {
        free(e);
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "cannot initialise DSP engine");
        return 4;
    }

    LinuxAudio *la = (LinuxAudio *)calloc(1, sizeof(LinuxAudio));
    if (!la) {
        engine_free(e);
        free(e);
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR, "out of memory allocating LinuxAudio");
        return 4;
    }
    int la_rc = linux_audio_open(la, in_dev, out_dev, mon_dev, low_latency, echo_cancel);
    if (la_rc != 0) {
        n3k0_sess_emit(cfg, N3K0_SESS_ERROR,
                       la->err_msg[0] ? la->err_msg : "could not open PipeWire/PulseAudio streams");
        free(la);
        engine_free(e);
        free(e);
        return la_rc;
    }
    pthread_mutex_lock(&g_wake_lock);
    __atomic_store_n(&g_la_active, la, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_wake_lock);
    if (echo_cancel) e->extra_lat_ms = 10.0;
    e->io_lat_samples = linux_audio_io_lat_samples(la);

    int np_init_en = __atomic_load_n(&g_rt_np_en, __ATOMIC_ACQUIRE);
    double dn_init = (double)n3k0_load_f32_bits(&g_rt_dn_bits);
    int dn_mode_init = __atomic_load_n(&g_rt_dn_mode, __ATOMIC_ACQUIRE);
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
        n3k0_sess_emit(cfg, N3K0_SESS_READY, ready_msg);
    }

#ifndef N3K0_ENGINE_NO_MAIN
    pthread_t th_in;
    int th_in_ok = 0;
    if (cfg->spawn_stdin_thread) th_in_ok = (pthread_create(&th_in, NULL, stdin_thread, NULL) == 0);
#endif

    n3k0_linux_boost_dsp_thread();

    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
        int wrc = linux_audio_wait_block(la, in, (!e->det_open && e->byp < 0.01), &g_running);
        if (wrc != 0) {
            if (wrc < 0 && __atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
                n3k0_sess_emit(cfg, N3K0_SESS_ERROR,
                               wrc == -5 ? "microphone disconnected or read failed"
                                         : "virtual output disconnected or write failed");
                rc = -wrc;
            }
            break;
        }
        engine_process(e, in, out);
        /* Lock-free atomic monitor read (zero mutex lock and zero pow() on RT DSP thread) */
        int mon_on = __atomic_load_n(&g_rt_mon_enable, __ATOMIC_ACQUIRE);
        float mon_gain = n3k0_load_f32_bits(&g_rt_mon_gain_bits);
        linux_audio_push_out(la, out, mon_on, mon_gain);
        e->io_lat_samples = linux_audio_io_lat_samples(la);
        e->io_xruns = linux_audio_xruns(la);
        wav_write_pair(out, e->dry_aligned, BLOCK_SIZE);
        if (cfg->on_meter) cfg->on_meter(e, cfg->user);
    }

#ifndef N3K0_ENGINE_NO_MAIN
    __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
    wake_all();
    if (th_in_ok) pthread_join(th_in, NULL);
    wav_shutdown_threads();
#else
    wav_stop_all();
#endif
    engine_free(e);
    free(e);
    pthread_mutex_lock(&g_wake_lock);
    __atomic_store_n(&g_la_active, NULL, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_wake_lock);
    linux_audio_close(la);
    free(la);
    return rc;
#endif
}

#endif /* !N3K0_ENGINE_AS_LIB */
#endif /* N3K0_SESSION_H */

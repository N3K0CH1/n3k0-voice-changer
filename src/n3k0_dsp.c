/* ------------------------------------------------------------------ */
/* libn3k0dsp implementation — 100% reentrant, RT-safe C DSP library  */
/* ------------------------------------------------------------------ */
#define N3K0_ENGINE_AS_LIB 1
#include "../voicechanger_engine.c"
#include "n3k0_dsp.h"

struct N3k0Dsp {
    Engine eng;
    int low_latency;
    unsigned pub_lat;       /* atomic latency snapshot (samples) */
    uint32_t tel_seq;       /* seqlock for lock-free cross-thread telemetry */
    uint32_t tel_snap_words[(sizeof(N3k0Telemetry) + 3u) / 4u]; /* atomic seqlock payload */
};

static unsigned n3k0_calc_lat_locked(const Engine *e) {
    unsigned dn_lat = 0u;
    if (__atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE) && (e->gtcrn.active || e->last_dn_delay == GT_LAT))
        dn_lat = GT_LAT;
    else if (e->dn.active || e->last_dn_delay == DN_HOP)
        dn_lat = DN_HOP;
    if (e->rvc_active_last && e->rvc.mix > 0.5 && e->rvc.latency_samples > 0)
        return (unsigned)e->rvc.latency_samples + dn_lat;
    unsigned lat = e->latency + dn_lat;
    if (__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && e->np.mix > 0.5) {
        int npl = __atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE);
        if (npl > 0) lat += (unsigned)npl;
    }
    return lat;
}

N3k0Dsp *n3k0_dsp_create(int low_latency) {
    N3k0Dsp *d = (N3k0Dsp *)calloc(1, sizeof(N3k0Dsp));
    if (!d) return NULL;
    d->low_latency = low_latency ? 1 : 0;
    if (engine_init(&d->eng, d->low_latency, 0.0, 0.0, NAN, NAN) != 0) {
        free(d);
        return NULL;
    }
    __atomic_store_n(&d->pub_lat, n3k0_calc_lat_locked(&d->eng), __ATOMIC_RELEASE);
    N3k0Telemetry init_tel;
    memset(&init_tel, 0, sizeof(init_tel));
    init_tel.in_db = -90.0;
    init_tel.out_db = -90.0;
    init_tel.latency_ms = 1000.0 * (double)n3k0_calc_lat_locked(&d->eng) / (double)SAMPLE_RATE;
    n3k0_seqlock_write_words(d->tel_snap_words, &init_tel, sizeof(N3k0Telemetry));
    return d;
}

void n3k0_dsp_destroy(N3k0Dsp *d) {
    if (!d) return;
    engine_free(&d->eng);
    free(d);
}

void n3k0_dsp_reset(N3k0Dsp *d) {
    if (!d) return;
    /* Strictly lock-free on the audio thread (CLAP [audio-thread] contract):
     * pull any pending seqlock snapshot from external writers WITHOUT wiping RT param updates! */
    Engine *e = &d->eng;
    uint32_t s1 = __atomic_load_n(&e->inst_pub_seq, __ATOMIC_ACQUIRE);
    if (s1 != e->inst_audio_seq && (s1 & 1u) == 0u) {
        Params tmp_p;
        n3k0_seqlock_read_words(&tmp_p, e->inst_pub_words, sizeof(Params));
        int tmp_rl = __atomic_load_n(&e->inst_pub_relearn, __ATOMIC_RELAXED);
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        uint32_t s2 = __atomic_load_n(&e->inst_pub_seq, __ATOMIC_RELAXED);
        if (s1 == s2) {
            e->inst_audio = tmp_p;
            e->inst_audio_relearn = tmp_rl;
            e->inst_audio_seq = s1;
        }
    }
    e->inst_audio_dirty = 0;
    e->inst_audio_relearn_pending = 0;
    Params saved = e->inst_audio;
    engine_reset_dsp(e, &saved);
    unsigned lat = n3k0_calc_lat_locked(e);
    __atomic_store_n(&d->pub_lat, lat, __ATOMIC_RELEASE);
    N3k0Telemetry reset_tel;
    memset(&reset_tel, 0, sizeof(reset_tel));
    reset_tel.in_db = -90.0;
    reset_tel.out_db = -90.0;
    reset_tel.applied_st = e->applied_st;
    reset_tel.applied_formant = e->applied_formant;
    reset_tel.latency_ms = 1000.0 * (double)lat / (double)SAMPLE_RATE;
    __atomic_add_fetch(&d->tel_seq, 1u, __ATOMIC_RELAXED);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    n3k0_seqlock_write_words(d->tel_snap_words, &reset_tel, sizeof(N3k0Telemetry));
    __atomic_add_fetch(&d->tel_seq, 1u, __ATOMIC_RELEASE);
}

int n3k0_dsp_set_param(N3k0Dsp *d, const char *key, double value) {
    if (!d || !key) return 0;
    pthread_mutex_lock(&d->eng.inst_lock);
    int rl = 0;
    int ok = apply_param_locked(&d->eng.inst_p, &rl, key, value);
    if (ok) {
        __atomic_add_fetch(&d->eng.inst_pub_seq, 1u, __ATOMIC_RELAXED);
        __atomic_thread_fence(__ATOMIC_RELEASE);
        n3k0_seqlock_write_words(d->eng.inst_pub_words, &d->eng.inst_p, sizeof(Params));
        if (rl) {
            int cur_rl = __atomic_load_n(&d->eng.inst_pub_relearn, __ATOMIC_RELAXED);
            __atomic_store_n(&d->eng.inst_pub_relearn, cur_rl + 1, __ATOMIC_RELAXED);
        }
        __atomic_add_fetch(&d->eng.inst_pub_seq, 1u, __ATOMIC_RELEASE);
    }
    pthread_mutex_unlock(&d->eng.inst_lock);
    return ok;
}

int n3k0_dsp_set_param_rt(N3k0Dsp *d, const char *key, double value) {
    if (!d || !key) return 0;
    int rl = 0;
    int ok = apply_param_locked(&d->eng.inst_audio, &rl, key, value);
    if (ok) {
        d->eng.inst_audio_dirty = 1;
        if (rl) d->eng.inst_audio_relearn_pending = 1;
    }
    return ok;
}

void n3k0_dsp_process_block(N3k0Dsp *d, const float *in_mono_256, float *out_mono_256) {
    if (!d || !in_mono_256 || !out_mono_256) return;
    Engine *e = &d->eng;
    engine_process(e, in_mono_256, out_mono_256);
    unsigned lat = n3k0_calc_lat_locked(e);
    __atomic_store_n(&d->pub_lat, lat, __ATOMIC_RELEASE);

    /* Publish telemetry snapshot on audio thread every ~42 ms (8 blocks) via lock-free seqlock */
    if (e->m_blocks >= 8) {
        double n = (double)e->m_blocks * (double)BLOCK_SIZE;
        N3k0Telemetry snap;
        memset(&snap, 0, sizeof(snap));
        snap.in_db = 10.0 * log10(e->m_in_sq / n + 1e-12);
        snap.out_db = 10.0 * log10(e->m_out_sq / n + 1e-12);
        snap.f0_hz = (double)e->ps.last_f0;
        snap.f0_est_hz = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0;
        snap.applied_st = e->applied_st;
        snap.applied_formant = e->applied_formant;
        snap.latency_ms = 1000.0 * (double)lat / (double)SAMPLE_RATE;
        snap.gate_gain = e->gate_gain;
        snap.comp_gr_db = e->comp_gr_db;
        snap.voiced = (e->backend == BK_CEP) ? e->cep.voiced : (e->ps.last_f0 > 0.0f);
        e->m_in_sq = e->m_out_sq = e->m_peak = e->m_in_peak = 0.0;
        e->m_blocks = 0;

        __atomic_add_fetch(&d->tel_seq, 1u, __ATOMIC_RELAXED);
        __atomic_thread_fence(__ATOMIC_RELEASE);
        n3k0_seqlock_write_words(d->tel_snap_words, &snap, sizeof(N3k0Telemetry));
        __atomic_add_fetch(&d->tel_seq, 1u, __ATOMIC_RELEASE);
    }
}

unsigned n3k0_dsp_get_latency_samples(const N3k0Dsp *d) {
    if (!d) return 0u;
    return __atomic_load_n(&d->pub_lat, __ATOMIC_ACQUIRE);
}

void n3k0_dsp_get_telemetry(N3k0Dsp *d, N3k0Telemetry *out) {
    if (!d || !out) return;
    N3k0Telemetry snap;
    memset(&snap, 0, sizeof(snap));
    for (int tries = 0; tries < 8; tries++) {
        uint32_t s1 = __atomic_load_n(&d->tel_seq, __ATOMIC_ACQUIRE);
        if (s1 & 1u) continue;
        n3k0_seqlock_read_words(&snap, d->tel_snap_words, sizeof(N3k0Telemetry));
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        uint32_t s2 = __atomic_load_n(&d->tel_seq, __ATOMIC_RELAXED);
        if (s1 == s2) {
            *out = snap;
            return;
        }
    }
    memset(out, 0, sizeof(*out));
    out->in_db = -90.0;
    out->out_db = -90.0;
}

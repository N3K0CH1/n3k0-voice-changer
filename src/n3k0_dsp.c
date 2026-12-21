/* ------------------------------------------------------------------ */
/* libn3k0dsp implementation — 100% reentrant per-instance DSP library */
/* ------------------------------------------------------------------ */
#define N3K0_ENGINE_AS_LIB 1
#include "../voicechanger_engine.c"
#include "n3k0_dsp.h"

struct N3k0Dsp {
    Engine eng;
    int low_latency;
};

N3k0Dsp *n3k0_dsp_create(int low_latency) {
    N3k0Dsp *d = (N3k0Dsp *)calloc(1, sizeof(N3k0Dsp));
    if (!d) return NULL;
    d->low_latency = low_latency ? 1 : 0;
    if (engine_init(&d->eng, d->low_latency, 0.0, 0.0, NAN, NAN) != 0) {
        free(d);
        return NULL;
    }
    return d;
}

void n3k0_dsp_destroy(N3k0Dsp *d) {
    if (!d) return;
    engine_free(&d->eng);
    free(d);
}

void n3k0_dsp_reset(N3k0Dsp *d) {
    if (!d) return;
    Params saved;
    pthread_mutex_lock(&d->eng.inst_lock);
    saved = d->eng.inst_p;
    pthread_mutex_unlock(&d->eng.inst_lock);
    engine_free(&d->eng);
    if (engine_init(&d->eng, d->low_latency, 0.0, 0.0, NAN, NAN) == 0) {
        pthread_mutex_lock(&d->eng.inst_lock);
        d->eng.inst_p = saved;
        d->eng.inst_dirty = 1;
        pthread_mutex_unlock(&d->eng.inst_lock);
    }
}

int n3k0_dsp_set_param(N3k0Dsp *d, const char *key, double value) {
    if (!d || !key) return 0;
    pthread_mutex_lock(&d->eng.inst_lock);
    int ok = apply_param_locked(&d->eng.inst_p, &d->eng.inst_relearn, key, value);
    if (ok) d->eng.inst_dirty = 1;
    pthread_mutex_unlock(&d->eng.inst_lock);
    return ok;
}

void n3k0_dsp_process_block(N3k0Dsp *d, const float *in_mono_256, float *out_mono_256) {
    if (!d || !in_mono_256 || !out_mono_256) return;
    engine_process(&d->eng, in_mono_256, out_mono_256);
}

unsigned n3k0_dsp_get_latency_samples(const N3k0Dsp *d) {
    if (!d) return 0u;
    const Engine *e = &d->eng;
    unsigned lat = e->latency;
    if (e->gtcrn.active) lat += GT_LAT;
    else if (e->dn.active) lat += DN_HOP;
    if (__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && e->np.mix > 0.5) {
        int npl = __atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE);
        if (npl > 0) lat += (unsigned)npl;
    }
    if (e->rvc_active_last && e->rvc.latency_samples > 0) lat = (unsigned)e->rvc.latency_samples;
    return lat;
}

void n3k0_dsp_get_telemetry(N3k0Dsp *d, N3k0Telemetry *out) {
    if (!d || !out) return;
    Engine *e = &d->eng;
    memset(out, 0, sizeof(*out));
    double n = (e->m_blocks > 0) ? (double)e->m_blocks * (double)BLOCK_SIZE : 1.0;
    out->in_db = (e->m_blocks > 0) ? (10.0 * log10(e->m_in_sq / n + 1e-12)) : -90.0;
    out->out_db = (e->m_blocks > 0) ? (10.0 * log10(e->m_out_sq / n + 1e-12)) : -90.0;
    e->m_in_sq = 0.0;
    e->m_out_sq = 0.0;
    e->m_peak = 0.0;
    e->m_in_peak = 0.0;
    e->m_blocks = 0;
    out->f0_hz = (double)e->ps.last_f0;
    out->f0_est_hz = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0;
    out->applied_st = e->applied_st;
    out->applied_formant = e->applied_formant;
    out->latency_ms = 1000.0 * (double)n3k0_dsp_get_latency_samples(d) / (double)SAMPLE_RATE;
    out->gate_gain = e->gate_gain;
    out->comp_gr_db = e->comp_gr_db;
    out->voiced = (e->backend == BK_CEP) ? e->cep.voiced : (e->ps.last_f0 > 0.0f);
}

/* ------------------------------------------------------------------ */
/* libn3k0dsp implementation — 100% reentrant, RT-safe C DSP library  */
/* Links cleanly against src/n3k0_dsp_core.c (zero unity #include!).  */
/* ------------------------------------------------------------------ */
#include <stdlib.h>
#include <string.h>

#include "n3k0_params.h"
#include "n3k0_dsp.h"
#include "n3k0_engine_internal.h"

struct N3k0Dsp {
    N3k0Engine *eng;
    unsigned pub_lat; /* atomic latency snapshot (samples) */
    uint32_t tel_seq; /* seqlock for lock-free cross-thread telemetry */
    uint32_t tel_snap_words[(sizeof(N3k0Telemetry) + 3u) / 4u];
};

N3k0Dsp *n3k0_dsp_create(int low_latency) {
    N3k0Dsp *d = (N3k0Dsp *)calloc(1, sizeof(N3k0Dsp));
    if (!d) return NULL;
    N3k0EngineInitOpts opts;
    memset(&opts, 0, sizeof(opts));
    opts.initial_params = n3k0_params_default();
    opts.low_latency = low_latency ? 1 : 0;
    opts.is_offline = 1;
    opts.h12_init = NAN;
    opts.conf_init = NAN;
    d->eng = n3k0_engine_create(&opts);
    if (!d->eng) {
        free(d);
        return NULL;
    }
    unsigned lat = n3k0_engine_calc_dsp_latency(d->eng);
    __atomic_store_n(&d->pub_lat, lat, __ATOMIC_RELEASE);
    N3k0Telemetry init_tel;
    memset(&init_tel, 0, sizeof(init_tel));
    init_tel.in_db = -90.0;
    init_tel.out_db = -90.0;
    init_tel.latency_ms = 1000.0 * (double)lat / (double)SAMPLE_RATE;
    n3k0_seqlock_write_words(d->tel_snap_words, &init_tel, sizeof(N3k0Telemetry));
    return d;
}

void n3k0_dsp_destroy(N3k0Dsp *d) {
    if (!d) return;
    n3k0_engine_destroy(d->eng);
    free(d);
}

void n3k0_dsp_reset(N3k0Dsp *d) {
    if (!d || !d->eng) return;
    n3k0_engine_reset_dsp(d->eng);
    unsigned lat = n3k0_engine_calc_dsp_latency(d->eng);
    __atomic_store_n(&d->pub_lat, lat, __ATOMIC_RELEASE);
    N3k0Telemetry reset_tel;
    memset(&reset_tel, 0, sizeof(reset_tel));
    reset_tel.in_db = -90.0;
    reset_tel.out_db = -90.0;
    reset_tel.latency_ms = 1000.0 * (double)lat / (double)SAMPLE_RATE;
    __atomic_add_fetch(&d->tel_seq, 1u, __ATOMIC_RELAXED);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    n3k0_seqlock_write_words(d->tel_snap_words, &reset_tel, sizeof(N3k0Telemetry));
    __atomic_add_fetch(&d->tel_seq, 1u, __ATOMIC_RELEASE);
}

int n3k0_dsp_set_param(N3k0Dsp *d, const char *key, double value) {
    return (d && d->eng) ? n3k0_engine_set_param_key(d->eng, key, value) : 0;
}

int n3k0_dsp_set_param_rt(N3k0Dsp *d, const char *key, double value) {
    return (d && d->eng) ? n3k0_engine_set_param_key_rt(d->eng, key, value) : 0;
}

int n3k0_dsp_set_param_id(N3k0Dsp *d, int param_id, double value) {
    return (d && d->eng) ? n3k0_engine_set_param_id(d->eng, param_id, value) : 0;
}

int n3k0_dsp_set_param_id_rt(N3k0Dsp *d, int param_id, double value) {
    return (d && d->eng) ? n3k0_engine_set_param_id_rt(d->eng, param_id, value) : 0;
}

void n3k0_dsp_process_block(N3k0Dsp *d, const float *in_mono_256, float *out_mono_256) {
    if (!d || !d->eng || !in_mono_256 || !out_mono_256) return;
    n3k0_engine_process(d->eng, in_mono_256, out_mono_256);
    unsigned lat = n3k0_engine_calc_dsp_latency(d->eng);
    __atomic_store_n(&d->pub_lat, lat, __ATOMIC_RELEASE);

    N3k0Telemetry snap;
    if (n3k0_engine_snapshot_dsp_telemetry(d->eng, &snap)) {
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

/* ------------------------------------------------------------------ */
/* N3K0 Neural Subsystem Translation Unit (GTCRN + FlashSR + RVC v2)  */
/* Single compilation unit isolating ONNX Runtime C API headers and   */
/* all neural engine implementations from pure-DSP and audio I/O TUs. */
/* ------------------------------------------------------------------ */
#ifndef _WIN32
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#endif

#include <stdlib.h>
#include <string.h>

#include "n3k0_params.h"
#include "n3k0_log.h"
#include "ort_shared.h"
#include "gtcrn_denoise.h"
#include "neural_polish.h"
#include "rvc_engine.h"
#include "n3k0_neural.h"

_Static_assert(N3K0_GT_LAT == GT_LAT, "N3K0_GT_LAT mismatch");
_Static_assert(N3K0_GT_LAT_PIPE == GT_LAT_PIPE, "N3K0_GT_LAT_PIPE mismatch");
_Static_assert(N3K0_NP_LAT == NP_LAT, "N3K0_NP_LAT mismatch");
_Static_assert(N3K0_NP_LAT_PIPE == NP_LAT_PIPE, "N3K0_NP_LAT_PIPE mismatch");
_Static_assert(N3K0_RVC_OUT_CAP == RVC_OUT_CAP, "N3K0_RVC_OUT_CAP mismatch");

struct N3k0NeuralCtx {
    GtcrnDenoiser gtcrn;
    NeuralPolish np;
    RvcEngine rvc;
    float rvc_dry_ring[RVC_OUT_CAP];
    float np_dry_delay[NP_LAT_PIPE];
};

void n3k0_ort_set_lib_hint(const char *path) {
    n3k0_ort_set_lib_hint_impl(path);
}

void n3k0_ort_set_asset_dir(const char *dir) {
    n3k0_ort_set_asset_dir_impl(dir);
}

void n3k0_ort_set_asset_override(const char *rel_path, const char *target_path) {
    n3k0_ort_set_asset_override_impl(rel_path, target_path);
}

N3k0NeuralCtx *n3k0_neural_create(int use_async, int force_np_pipe) {
    N3k0NeuralCtx *ctx = (N3k0NeuralCtx *)calloc(1, sizeof(N3k0NeuralCtx));
    if (!ctx) return NULL;
    gtcrn_init_struct(&ctx->gtcrn, use_async ? 1 : 0);
    rvc_init(&ctx->rvc, use_async ? 1 : 0);
    np_init_struct(&ctx->np, SAMPLE_RATE, (use_async || force_np_pipe) ? 1 : 0);
    return ctx;
}

void n3k0_neural_destroy(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    rvc_free(&ctx->rvc);
    np_free(&ctx->np);
    gtcrn_free(&ctx->gtcrn);
    free(ctx);
}

/* ---- GTCRN ---- */
int n3k0_neural_gtcrn_init_sync(N3k0NeuralCtx *ctx, int use_pipe) {
    if (!ctx) return -1;
    return gtcrn_load_sync_ex(&ctx->gtcrn, use_pipe ? 1 : 0);
}

void n3k0_neural_gtcrn_start_load_async(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    gtcrn_start_load_async(&ctx->gtcrn);
}

int n3k0_neural_gtcrn_is_available(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->gtcrn.available, __ATOMIC_ACQUIRE);
}

int n3k0_neural_gtcrn_is_active(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return ctx->gtcrn.active;
}

int n3k0_neural_gtcrn_is_dirty(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return ctx->gtcrn.dirty_state;
}

unsigned n3k0_neural_gtcrn_latency(const N3k0NeuralCtx *ctx) {
    if (!ctx) return (unsigned)GT_LAT;
    return gtcrn_latency_samples(&ctx->gtcrn);
}

double n3k0_neural_gtcrn_last_att_db(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0.0;
    return ctx->gtcrn.last_att_db;
}

void n3k0_neural_gtcrn_reset(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    gtcrn_reset(&ctx->gtcrn);
}

int n3k0_neural_gtcrn_prime_async_poll(N3k0NeuralCtx *ctx, const float *ring, uint64_t pos) {
    if (!ctx) return 0;
    return gtcrn_prime_async_poll(&ctx->gtcrn, ring, pos);
}

void n3k0_neural_gtcrn_process(N3k0NeuralCtx *ctx, float *buf, int n, double strength) {
    if (!ctx) return;
    gtcrn_process(&ctx->gtcrn, buf, n, strength);
}

void n3k0_neural_gtcrn_set_available_test(N3k0NeuralCtx *ctx, int avail) {
    if (!ctx) return;
    __atomic_store_n(&ctx->gtcrn.available, avail ? 1 : 0, __ATOMIC_RELEASE);
}

/* ---- FlashSR Neural Polish ---- */
int n3k0_neural_np_load_sync(N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return np_load(&ctx->np);
}

void n3k0_neural_np_start_load_async(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    np_start_load_async(&ctx->np);
}

int n3k0_neural_np_is_available(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->np.available, __ATOMIC_ACQUIRE);
}

int n3k0_neural_np_init_tried(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->np.init_tried, __ATOMIC_ACQUIRE);
}

int n3k0_neural_np_active_lat(const N3k0NeuralCtx *ctx) {
    if (!ctx) return NP_LAT;
    return __atomic_load_n(&ctx->np.active_lat, __ATOMIC_ACQUIRE);
}

double n3k0_neural_np_mix(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0.0;
    return ctx->np.mix;
}

void n3k0_neural_np_set_initial_active(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    ctx->np.mix = 1.0;
    ctx->np.prime_left = 0;
}

void n3k0_neural_np_reset_state(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    np_reset_state(&ctx->np);
}

void n3k0_neural_np_process(N3k0NeuralCtx *ctx, float *buf, int n, int enable, int voice_mode) {
    if (!ctx) return;
    np_process(&ctx->np, buf, n, enable, voice_mode);
}

float *n3k0_neural_np_dry_delay_buf(N3k0NeuralCtx *ctx) {
    return ctx ? ctx->np_dry_delay : NULL;
}

/* ---- RVC v2 Persona ---- */
int n3k0_neural_rvc_load_sync(N3k0NeuralCtx *ctx, const char *voice, const char *vec,
                              const char *fcpe, const char *idx_path, const char *voice2,
                              int ep_pref, int chunk_ms, int enable_immediately) {
    if (!ctx) return 0;
    if (!rvc_load_sync2(&ctx->rvc, voice, vec, fcpe, idx_path, voice2, ep_pref)) return 0;
    ctx->rvc.active_chunk_ms = rvc_quantize_chunk_ms(chunk_ms);
    ctx->rvc.latency_samples = rvc_calc_latency_samples(&ctx->rvc, chunk_ms);
    ctx->rvc.seen_load_gen = __atomic_load_n(&ctx->rvc.load_gen, __ATOMIC_ACQUIRE);
    if (enable_immediately) {
        ctx->rvc.mix = 1.0;
        ctx->rvc.primed = 1;
    }
    return 1;
}

void n3k0_neural_rvc_request_load_async(N3k0NeuralCtx *ctx, const char *voice, const char *vec,
                                        const char *fcpe, const char *idx_path,
                                        const char *voice2, int ep_pref) {
    if (!ctx) return;
    rvc_request_load_async2(&ctx->rvc, voice, vec, fcpe, idx_path, voice2, ep_pref);
}

void n3k0_neural_rvc_unload_async(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    rvc_unload_async(&ctx->rvc);
}

void n3k0_neural_rvc_reset_stream(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    ctx->rvc.mix = 0.0;
    ctx->rvc.pending_chunk_ms = 0;
    rvc_reset_stream(&ctx->rvc);
}

int n3k0_neural_rvc_is_ready(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->rvc.ready, __ATOMIC_ACQUIRE);
}

int n3k0_neural_rvc_is_loading(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->rvc.loading, __ATOMIC_ACQUIRE);
}

int n3k0_neural_rvc_is_failed(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->rvc.failed, __ATOMIC_ACQUIRE);
}

double n3k0_neural_rvc_mix(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0.0;
    return ctx->rvc.mix;
}

int n3k0_neural_rvc_active_chunk_ms(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 160;
    return ctx->rvc.active_chunk_ms;
}

int n3k0_neural_rvc_pending_chunk_ms(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return ctx->rvc.pending_chunk_ms;
}

int n3k0_neural_rvc_pending_hotswap(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    if (!__atomic_load_n(&ctx->rvc.ready, __ATOMIC_ACQUIRE)) return 0;
    uint32_t lg = __atomic_load_n(&ctx->rvc.load_gen, __ATOMIC_ACQUIRE);
    return (lg != ctx->rvc.seen_load_gen && ctx->rvc.mix > 1e-6) ? 1 : 0;
}

int n3k0_neural_rvc_latency_samples(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return ctx->rvc.latency_samples;
}

double n3k0_neural_rvc_last_ms(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0.0;
    return 0.1 * (double)__atomic_load_n(&ctx->rvc.last_ms_x10, __ATOMIC_ACQUIRE);
}

int n3k0_neural_rvc_ep_active(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->rvc.ep_active_pub, __ATOMIC_ACQUIRE);
}

int n3k0_neural_rvc_sr(const N3k0NeuralCtx *ctx) {
    if (!ctx) return 0;
    return __atomic_load_n(&ctx->rvc.sr_pub, __ATOMIC_ACQUIRE);
}

int n3k0_neural_rvc_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                            int n, float cur_viterbi_f0, const N3k0RvcCtl *ctl) {
    if (!ctx || !ctl) return 0;
    RvcCtl rc;
    rc.enable = ctl->enable;
    rc.pitch_st = ctl->pitch_st;
    rc.protect = ctl->protect;
    rc.index_rate = ctl->index_rate;
    rc.rms_mix = ctl->rms_mix;
    rc.chunk_ms = ctl->chunk_ms;
    rc.ep_pref = ctl->ep_pref;
    rc.sid = ctl->sid;
    rc.auto_pitch = ctl->auto_pitch;
    rc.target_hz = ctl->target_hz;
    rc.speaker_f0 = ctl->speaker_f0;
    rc.low_latency = ctl->low_latency;
    rc.silence_thr = ctl->silence_thr;
    rc.morph = ctl->morph;
    rc.dsp_preroll_hold = ctl->dsp_preroll_hold;
    return rvc_process(&ctx->rvc, in48, out48, mix_out, n, cur_viterbi_f0, &rc);
}

float *n3k0_neural_rvc_dry_ring_buf(N3k0NeuralCtx *ctx) {
    return ctx ? ctx->rvc_dry_ring : NULL;
}

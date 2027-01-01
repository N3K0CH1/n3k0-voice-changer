/* ------------------------------------------------------------------ */
/* N3K0 Neural Subsystem Translation Unit                             */
/* Single compilation unit isolating ONNX Runtime C API headers and   */
/* all neural engines (GTCRN, FlashSR, PC-NSF, RVC v2, MeanVC2,       */
/* Seed-VC v2) from pure-DSP and audio I/O TUs.                       */
/* Heavy neural voice engines are lazily heap-allocated on first load */
/* via atomic acquire/release so idle Pure-DSP sessions use 0 extra   */
/* MB of RAM and incur zero startup table-init overhead!              */
/* ------------------------------------------------------------------ */
#ifndef _WIN32
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#endif

#include <pthread.h>
#include <stdlib.h>
#include <string.h>

#include "n3k0_params.h"
#include "n3k0_log.h"
#include "ort_shared.h"
#include "gtcrn_denoise.h"
#include "neural_polish.h"
#include "rvc_engine.h"
#include "meanvc2_engine.h"
#include "pcnsf_engine.h"
#include "seedvc_engine.h"
#include "n3k0_neural.h"

_Static_assert(N3K0_GT_LAT == GT_LAT, "N3K0_GT_LAT mismatch");
_Static_assert(N3K0_GT_LAT_PIPE == GT_LAT_PIPE, "N3K0_GT_LAT_PIPE mismatch");
_Static_assert(N3K0_NP_LAT == NP_LAT, "N3K0_NP_LAT mismatch");
_Static_assert(N3K0_NP_LAT_PIPE == NP_LAT_PIPE, "N3K0_NP_LAT_PIPE mismatch");
_Static_assert(N3K0_RVC_OUT_CAP == RVC_OUT_CAP, "N3K0_RVC_OUT_CAP mismatch");

struct N3k0NeuralCtx {
    int use_async;
    pthread_mutex_t alloc_lock;
    GtcrnDenoiser gtcrn;
    NeuralPolish np;
    RvcEngine *rvc;       /* lazily allocated atomic ptr */
    MeanVc2Engine *mvc;   /* lazily allocated atomic ptr */
    PcNsfEngine *pcnsf;   /* lazily allocated atomic ptr */
    SeedVcEngine *svc;    /* lazily allocated atomic ptr */
    float rvc_dry_ring[N3K0_NEURAL_DRY_CAP];
    float np_dry_delay[NP_LAT_PIPE];
};

static inline RvcEngine *get_rvc(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->rvc, __ATOMIC_ACQUIRE) : NULL;
}
static inline MeanVc2Engine *get_mvc(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->mvc, __ATOMIC_ACQUIRE) : NULL;
}
static inline PcNsfEngine *get_pcnsf(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->pcnsf, __ATOMIC_ACQUIRE) : NULL;
}
static inline SeedVcEngine *get_svc(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->svc, __ATOMIC_ACQUIRE) : NULL;
}

static RvcEngine *ensure_rvc(N3k0NeuralCtx *ctx) {
    if (!ctx) return NULL;
    RvcEngine *p = __atomic_load_n(&ctx->rvc, __ATOMIC_ACQUIRE);
    if (p) return p;
    pthread_mutex_lock(&ctx->alloc_lock);
    p = __atomic_load_n(&ctx->rvc, __ATOMIC_RELAXED);
    if (!p) {
        p = (RvcEngine *)calloc(1, sizeof(RvcEngine));
        if (p) {
            rvc_init(p, ctx->use_async);
            __atomic_store_n(&ctx->rvc, p, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&ctx->alloc_lock);
    return p;
}

static MeanVc2Engine *ensure_mvc(N3k0NeuralCtx *ctx) {
    if (!ctx) return NULL;
    MeanVc2Engine *p = __atomic_load_n(&ctx->mvc, __ATOMIC_ACQUIRE);
    if (p) return p;
    pthread_mutex_lock(&ctx->alloc_lock);
    p = __atomic_load_n(&ctx->mvc, __ATOMIC_RELAXED);
    if (!p) {
        p = (MeanVc2Engine *)calloc(1, sizeof(MeanVc2Engine));
        if (p) {
            mvc_init(p, ctx->use_async);
            __atomic_store_n(&ctx->mvc, p, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&ctx->alloc_lock);
    return p;
}

static PcNsfEngine *ensure_pcnsf(N3k0NeuralCtx *ctx) {
    if (!ctx) return NULL;
    PcNsfEngine *p = __atomic_load_n(&ctx->pcnsf, __ATOMIC_ACQUIRE);
    if (p) return p;
    pthread_mutex_lock(&ctx->alloc_lock);
    p = __atomic_load_n(&ctx->pcnsf, __ATOMIC_RELAXED);
    if (!p) {
        p = (PcNsfEngine *)calloc(1, sizeof(PcNsfEngine));
        if (p) {
            pcnsf_init(p, ctx->use_async);
            __atomic_store_n(&ctx->pcnsf, p, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&ctx->alloc_lock);
    return p;
}

static SeedVcEngine *ensure_svc(N3k0NeuralCtx *ctx) {
    if (!ctx) return NULL;
    SeedVcEngine *p = __atomic_load_n(&ctx->svc, __ATOMIC_ACQUIRE);
    if (p) return p;
    pthread_mutex_lock(&ctx->alloc_lock);
    p = __atomic_load_n(&ctx->svc, __ATOMIC_RELAXED);
    if (!p) {
        p = (SeedVcEngine *)calloc(1, sizeof(SeedVcEngine));
        if (p) {
            svc_init(p, ctx->use_async);
            __atomic_store_n(&ctx->svc, p, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&ctx->alloc_lock);
    return p;
}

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
    ctx->use_async = use_async ? 1 : 0;
    pthread_mutex_init(&ctx->alloc_lock, NULL);
    gtcrn_init_struct(&ctx->gtcrn, ctx->use_async);
    np_init_struct(&ctx->np, SAMPLE_RATE, (use_async || force_np_pipe) ? 1 : 0);
    return ctx;
}

void n3k0_neural_destroy(N3k0NeuralCtx *ctx) {
    if (!ctx) return;
    SeedVcEngine *svc = get_svc(ctx);
    if (svc) { svc_free(svc); free(svc); ctx->svc = NULL; }
    PcNsfEngine *pcnsf = get_pcnsf(ctx);
    if (pcnsf) { pcnsf_free(pcnsf); free(pcnsf); ctx->pcnsf = NULL; }
    MeanVc2Engine *mvc = get_mvc(ctx);
    if (mvc) { mvc_free(mvc); free(mvc); ctx->mvc = NULL; }
    RvcEngine *rvc = get_rvc(ctx);
    if (rvc) { rvc_free(rvc); free(rvc); ctx->rvc = NULL; }
    np_free(&ctx->np);
    gtcrn_free(&ctx->gtcrn);
    pthread_mutex_destroy(&ctx->alloc_lock);
    free(ctx);
}

/* ---- GTCRN ---- */
int n3k0_neural_gtcrn_init_sync(N3k0NeuralCtx *ctx, int use_pipe) {
    if (!ctx) return -1;
    return gtcrn_load_sync_ex(&ctx->gtcrn, use_pipe ? 1 : 0);
}
void n3k0_neural_gtcrn_start_load_async(N3k0NeuralCtx *ctx) {
    if (ctx) gtcrn_start_load_async(&ctx->gtcrn);
}
int n3k0_neural_gtcrn_is_available(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->gtcrn.available, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_gtcrn_is_active(const N3k0NeuralCtx *ctx) {
    return ctx ? ctx->gtcrn.active : 0;
}
int n3k0_neural_gtcrn_is_dirty(const N3k0NeuralCtx *ctx) {
    return ctx ? ctx->gtcrn.dirty_state : 0;
}
unsigned n3k0_neural_gtcrn_latency(const N3k0NeuralCtx *ctx) {
    return ctx ? gtcrn_latency_samples(&ctx->gtcrn) : (unsigned)GT_LAT;
}
double n3k0_neural_gtcrn_last_att_db(const N3k0NeuralCtx *ctx) {
    return ctx ? ctx->gtcrn.last_att_db : 0.0;
}
void n3k0_neural_gtcrn_reset(N3k0NeuralCtx *ctx) {
    if (ctx) gtcrn_reset(&ctx->gtcrn);
}
int n3k0_neural_gtcrn_prime_async_poll(N3k0NeuralCtx *ctx, const float *ring, uint64_t pos) {
    return ctx ? gtcrn_prime_async_poll(&ctx->gtcrn, ring, pos) : 0;
}
void n3k0_neural_gtcrn_process(N3k0NeuralCtx *ctx, float *buf, int n, double strength) {
    if (ctx) gtcrn_process(&ctx->gtcrn, buf, n, strength);
}
void n3k0_neural_gtcrn_set_available_test(N3k0NeuralCtx *ctx, int avail) {
    if (ctx) __atomic_store_n(&ctx->gtcrn.available, avail ? 1 : 0, __ATOMIC_RELEASE);
}

/* ---- FlashSR Neural Polish ---- */
int n3k0_neural_np_load_sync(N3k0NeuralCtx *ctx) {
    return ctx ? np_load(&ctx->np) : 0;
}
void n3k0_neural_np_start_load_async(N3k0NeuralCtx *ctx) {
    if (ctx) np_start_load_async(&ctx->np);
}
int n3k0_neural_np_is_available(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->np.available, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_np_init_tried(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->np.init_tried, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_np_active_lat(const N3k0NeuralCtx *ctx) {
    return ctx ? __atomic_load_n(&ctx->np.active_lat, __ATOMIC_ACQUIRE) : NP_LAT;
}
double n3k0_neural_np_mix(const N3k0NeuralCtx *ctx) {
    return ctx ? ctx->np.mix : 0.0;
}
void n3k0_neural_np_set_initial_active(N3k0NeuralCtx *ctx) {
    if (ctx) { ctx->np.mix = 1.0; ctx->np.prime_left = 0; }
}
void n3k0_neural_np_reset_state(N3k0NeuralCtx *ctx) {
    if (ctx) np_reset_state(&ctx->np);
}
void n3k0_neural_np_process(N3k0NeuralCtx *ctx, float *buf, int n, int enable, int voice_mode) {
    if (ctx) np_process(&ctx->np, buf, n, enable, voice_mode);
}
float *n3k0_neural_np_dry_delay_buf(N3k0NeuralCtx *ctx) {
    return ctx ? ctx->np_dry_delay : NULL;
}

/* ---- RVC v2 Persona ---- */
int n3k0_neural_rvc_load_sync(N3k0NeuralCtx *ctx, const char *voice, const char *vec,
                              const char *fcpe, const char *idx_path, const char *voice2,
                              int ep_pref, int chunk_ms, int enable_immediately) {
    RvcEngine *r = ensure_rvc(ctx);
    if (!r) return 0;
    if (!rvc_load_sync2(r, voice, vec, fcpe, idx_path, voice2, ep_pref)) return 0;
    r->active_chunk_ms = rvc_quantize_chunk_ms(chunk_ms);
    r->pending_chunk_ms = 0;
    __atomic_store_n(&r->latency_samples, rvc_calc_latency_samples(r, chunk_ms), __ATOMIC_RELEASE);
    r->seen_load_gen = __atomic_load_n(&r->load_gen, __ATOMIC_ACQUIRE);
    r->prime_started = 0;
    r->prime_wait48 = 0;
    if (enable_immediately && !ctx->use_async) { r->mix = 1.0; }
    return 1;
}
void n3k0_neural_rvc_request_load_async(N3k0NeuralCtx *ctx, const char *voice, const char *vec,
                                        const char *fcpe, const char *idx_path,
                                        const char *voice2, int ep_pref) {
    RvcEngine *r = ensure_rvc(ctx);
    if (r) rvc_request_load_async2(r, voice, vec, fcpe, idx_path, voice2, ep_pref);
}
void n3k0_neural_rvc_unload_async(N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    if (r) rvc_unload_async(r);
}
void n3k0_neural_rvc_reset_stream(N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    if (!r) return;
    r->mix = 0.0;
    r->pending_chunk_ms = 0;
    rvc_reset_stream(r);
}
int n3k0_neural_rvc_is_ready(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? __atomic_load_n(&r->ready, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_rvc_is_loading(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? __atomic_load_n(&r->loading, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_rvc_is_failed(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? __atomic_load_n(&r->failed, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_rvc_mix(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? r->mix : 0.0;
}
int n3k0_neural_rvc_active_chunk_ms(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? r->active_chunk_ms : 160;
}
int n3k0_neural_rvc_pending_chunk_ms(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? r->pending_chunk_ms : 0;
}
int n3k0_neural_rvc_pending_hotswap(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    if (!r || !__atomic_load_n(&r->ready, __ATOMIC_ACQUIRE)) return 0;
    uint32_t lg = __atomic_load_n(&r->load_gen, __ATOMIC_ACQUIRE);
    return (lg != r->seen_load_gen && r->mix > 1e-6) ? 1 : 0;
}
int n3k0_neural_rvc_latency_samples(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? __atomic_load_n(&r->latency_samples, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_rvc_last_ms(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? (0.1 * (double)__atomic_load_n(&r->last_ms_x10, __ATOMIC_ACQUIRE)) : 0.0;
}
int n3k0_neural_rvc_ep_active(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? __atomic_load_n(&r->ep_active_pub, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_rvc_sr(const N3k0NeuralCtx *ctx) {
    RvcEngine *r = get_rvc(ctx);
    return r ? __atomic_load_n(&r->sr_pub, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_rvc_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                            int n, float cur_viterbi_f0, const N3k0RvcCtl *ctl) {
    RvcEngine *r = get_rvc(ctx);
    if (!r || !ctl) return 0;
    RvcCtl rc = {
        .enable = ctl->enable, .pitch_st = ctl->pitch_st, .protect = ctl->protect,
        .index_rate = ctl->index_rate, .rms_mix = ctl->rms_mix, .chunk_ms = ctl->chunk_ms,
        .ep_pref = ctl->ep_pref, .sid = ctl->sid, .auto_pitch = ctl->auto_pitch,
        .target_hz = ctl->target_hz, .speaker_f0 = ctl->speaker_f0, .low_latency = ctl->low_latency,
        .silence_thr = ctl->silence_thr, .morph = ctl->morph, .dsp_preroll_hold = ctl->dsp_preroll_hold,
    };
    return rvc_process(r, in48, out48, mix_out, n, cur_viterbi_f0, &rc);
}
float *n3k0_neural_rvc_dry_ring_buf(N3k0NeuralCtx *ctx) {
    return ctx ? ctx->rvc_dry_ring : NULL;
}

/* ---- MeanVC2 Zero-Shot Streaming ---- */
int n3k0_neural_mvc_load_sync(N3k0NeuralCtx *ctx, const char *dir, const char *ref1,
                              const char *ref2, int preset, int ep_pref, int enable_immediately) {
    MeanVc2Engine *m = ensure_mvc(ctx);
    if (!m) return 0;
    if (!mvc_load_sync(m, dir, ref1, ref2, preset, ep_pref)) return 0;
    m->rt_preset = m->loaded_preset;
    m->rt_c_window = m->c_window;
    m->rt_c_stride = m->c_stride;
    m->seen_load_gen = __atomic_load_n(&m->load_gen, __ATOMIC_ACQUIRE);
    m->prime_started = 0;
    m->prime_wait48 = 0;
    m->jobs_submitted = 0;
    if (enable_immediately && !ctx->use_async) m->mix = 1.0;
    return 1;
}
void n3k0_neural_mvc_request_load_async(N3k0NeuralCtx *ctx, const char *dir, const char *ref1,
                                        const char *ref2, int preset, int ep_pref) {
    MeanVc2Engine *m = ensure_mvc(ctx);
    if (m) mvc_request_load_async(m, dir, ref1, ref2, preset, ep_pref);
}
void n3k0_neural_mvc_unload_async(N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    if (m) mvc_unload_async(m);
}
void n3k0_neural_mvc_reset_stream(N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    if (!m) return;
    m->mix = 0.0;
    mvc_reset_stream(m);
}
int n3k0_neural_mvc_is_ready(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    return m ? __atomic_load_n(&m->ready, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_mvc_is_loading(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    return m ? __atomic_load_n(&m->loading, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_mvc_is_failed(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    return m ? __atomic_load_n(&m->failed, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_mvc_mix(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    return m ? m->mix : 0.0;
}
int n3k0_neural_mvc_pending_hotswap(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    if (!m || !__atomic_load_n(&m->ready, __ATOMIC_ACQUIRE)) return 0;
    uint32_t lg = __atomic_load_n(&m->load_gen, __ATOMIC_ACQUIRE);
    return (lg != m->seen_load_gen && m->mix > 1e-6) ? 1 : 0;
}
int n3k0_neural_mvc_latency_samples(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    return m ? __atomic_load_n(&m->latency_samples, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_mvc_last_ms(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    return m ? (0.1 * (double)__atomic_load_n(&m->last_ms_x10, __ATOMIC_ACQUIRE)) : 0.0;
}
int n3k0_neural_mvc_ep_active(const N3k0NeuralCtx *ctx) {
    MeanVc2Engine *m = get_mvc(ctx);
    return m ? __atomic_load_n(&m->ep_active_pub, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_mvc_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                            int n, const N3k0MeanVcCtl *ctl) {
    MeanVc2Engine *m = get_mvc(ctx);
    if (!m || !ctl) return 0;
    MeanVcCtl mc = {
        .enable = ctl->enable, .preset = ctl->preset, .steps = ctl->steps,
        .morph = ctl->morph, .silence_thr = ctl->silence_thr,
        .dsp_preroll_hold = ctl->dsp_preroll_hold,
    };
    return mvc_process(m, in48, out48, mix_out, n, &mc);
}

/* ---- PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural Source-Filter ---- */
int n3k0_neural_pcnsf_load_sync(N3k0NeuralCtx *ctx, const char *model_path, int ep_pref,
                                int low_latency, int enable_immediately) {
    PcNsfEngine *p = ensure_pcnsf(ctx);
    if (!p) return 0;
    if (!pcnsf_load_sync(p, model_path, ep_pref, low_latency)) return 0;
    p->seen_load_gen = __atomic_load_n(&p->load_gen, __ATOMIC_ACQUIRE);
    p->prime_started = 0;
    p->prime_wait48 = 0;
    if (enable_immediately && !ctx->use_async) { p->mix = 1.0; }
    return 1;
}
void n3k0_neural_pcnsf_request_load_async(N3k0NeuralCtx *ctx, const char *model_path,
                                          int ep_pref, int low_latency) {
    PcNsfEngine *p = ensure_pcnsf(ctx);
    if (p) pcnsf_request_load_async(p, model_path, ep_pref, low_latency);
}
void n3k0_neural_pcnsf_unload_async(N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    if (p) pcnsf_unload_async(p);
}
void n3k0_neural_pcnsf_reset_stream(N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    if (!p) return;
    p->mix = 0.0;
    pcnsf_reset_stream(p);
}
int n3k0_neural_pcnsf_is_ready(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? __atomic_load_n(&p->ready, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_pcnsf_is_loading(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? __atomic_load_n(&p->loading, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_pcnsf_is_failed(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? __atomic_load_n(&p->failed, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_pcnsf_mix(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? p->mix : 0.0;
}
int n3k0_neural_pcnsf_pending_hotswap(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    if (!p || !__atomic_load_n(&p->ready, __ATOMIC_ACQUIRE)) return 0;
    uint32_t lg = __atomic_load_n(&p->load_gen, __ATOMIC_ACQUIRE);
    return (lg != p->seen_load_gen && p->mix > 1e-6) ? 1 : 0;
}
int n3k0_neural_pcnsf_active_chunk_f(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? p->active_chunk_f : 6;
}
int n3k0_neural_pcnsf_pending_chunk_f(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? p->pending_chunk_f : 0;
}
int n3k0_neural_pcnsf_latency_samples(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? __atomic_load_n(&p->latency_samples, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_pcnsf_last_ms(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? (0.1 * (double)__atomic_load_n(&p->last_ms_x10, __ATOMIC_ACQUIRE)) : 0.0;
}
int n3k0_neural_pcnsf_ep_active(const N3k0NeuralCtx *ctx) {
    PcNsfEngine *p = get_pcnsf(ctx);
    return p ? __atomic_load_n(&p->ep_active_pub, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_pcnsf_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                              int n, float cur_viterbi_f0, const N3k0PcNsfCtl *ctl) {
    PcNsfEngine *p = get_pcnsf(ctx);
    if (!p || !ctl) return 0;
    PcNsfCtl pc = {
        .enable = ctl->enable, .voice_mode = ctl->voice_mode, .shift_st = ctl->shift_st,
        .formant = ctl->formant, .target_hz = ctl->target_hz, .speaker_f0 = ctl->speaker_f0,
        .intonation = ctl->intonation, .light = ctl->light, .low_latency = ctl->low_latency,
        .silence_thr = ctl->silence_thr, .dsp_preroll_hold = ctl->dsp_preroll_hold,
    };
    return pcnsf_process(p, in48, out48, mix_out, n, cur_viterbi_f0, &pc);
}

/* ---- Seed-VC v2 Ultra-Natural Zero-Shot Streaming ---- */
int n3k0_neural_svc_load_sync(N3k0NeuralCtx *ctx, const char *dir, const char *ref_path,
                              int ep_pref, int chunk_ms, int enable_immediately) {
    SeedVcEngine *s = ensure_svc(ctx);
    if (!s) return 0;
    if (!svc_load_sync(s, dir, ref_path, ep_pref, chunk_ms)) return 0;
    s->seen_load_gen = __atomic_load_n(&s->load_gen, __ATOMIC_ACQUIRE);
    s->prime_started = 0;
    s->prime_wait48 = 0;
    if (enable_immediately && !ctx->use_async) { s->mix = 1.0; }
    return 1;
}
void n3k0_neural_svc_request_load_async(N3k0NeuralCtx *ctx, const char *dir, const char *ref_path,
                                        int ep_pref, int chunk_ms) {
    SeedVcEngine *s = ensure_svc(ctx);
    if (s) svc_request_load_async(s, dir, ref_path, ep_pref, chunk_ms);
}
void n3k0_neural_svc_unload_async(N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    if (s) svc_unload_async(s);
}
void n3k0_neural_svc_reset_stream(N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    if (!s) return;
    s->mix = 0.0;
    svc_reset_stream(s);
}
int n3k0_neural_svc_is_ready(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? __atomic_load_n(&s->ready, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_svc_is_loading(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? __atomic_load_n(&s->loading, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_svc_is_failed(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? __atomic_load_n(&s->failed, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_svc_mix(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? s->mix : 0.0;
}
int n3k0_neural_svc_pending_hotswap(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    if (!s || !__atomic_load_n(&s->ready, __ATOMIC_ACQUIRE)) return 0;
    uint32_t lg = __atomic_load_n(&s->load_gen, __ATOMIC_ACQUIRE);
    return (lg != s->seen_load_gen && s->mix > 1e-6) ? 1 : 0;
}
int n3k0_neural_svc_active_chunk_ms(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? s->active_chunk_ms : 320;
}
int n3k0_neural_svc_pending_chunk_ms(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? s->pending_chunk_ms : 0;
}
int n3k0_neural_svc_latency_samples(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? __atomic_load_n(&s->latency_samples, __ATOMIC_ACQUIRE) : 0;
}
double n3k0_neural_svc_last_ms(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? (0.1 * (double)__atomic_load_n(&s->last_ms_x10, __ATOMIC_ACQUIRE)) : 0.0;
}
int n3k0_neural_svc_ep_active(const N3k0NeuralCtx *ctx) {
    SeedVcEngine *s = get_svc(ctx);
    return s ? __atomic_load_n(&s->ep_active_pub, __ATOMIC_ACQUIRE) : 0;
}
int n3k0_neural_svc_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                            int n, const N3k0SeedVcCtl *ctl) {
    SeedVcEngine *s = get_svc(ctx);
    if (!s || !ctl) return 0;
    SeedVcCtl sc = {
        .enable = ctl->enable, .steps = ctl->steps, .cfg = ctl->cfg,
        .chunk_ms = ctl->chunk_ms, .ep_pref = ctl->ep_pref, .silence_thr = ctl->silence_thr,
        .dsp_preroll_hold = ctl->dsp_preroll_hold,
    };
    return svc_process(s, in48, out48, mix_out, n, &sc);
}

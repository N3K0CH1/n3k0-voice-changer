/* ------------------------------------------------------------------ */
/* N3K0 Internal Opaque DSP Engine Interface                          */
/* Shared between n3k0_dsp_core.c, n3k0_session.c, n3k0_engine_api.c, */
/* n3k0_dsp.c, and CLI voicechanger_engine.c with zero static globals */
/* and zero leaked DSP implementation headers.                        */
/* ------------------------------------------------------------------ */
#ifndef N3K0_ENGINE_INTERNAL_H
#define N3K0_ENGINE_INTERNAL_H

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#include "n3k0_params.h"
#include "n3k0_dsp.h"
#include "n3k0_engine_api.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct N3k0Engine N3k0Engine;

typedef struct {
    Params initial_params;
    int low_latency;
    int is_offline;      /* 1 = synchronous deterministic offline mode, 0 = async live mode */
    int force_np_pipe;   /* 1 = force FlashSR async worker even in offline mode (--np-pipe) */
    double f0_init;
    double timbre_init;
    double h12_init;
    double conf_init;
    const char *rvc_voice;
    const char *rvc_voice2;
    const char *rvc_vec;
    const char *rvc_fcpe;
    const char *rvc_index;
    const char *meanvc_dir;
    const char *meanvc_ref;
    const char *meanvc_ref2;
    const char *pcnsf_model;
    int load_pcnsf;      /* 1 = load PC-NSF (bundled fallback if pcnsf_model is empty) */
    const char *seedvc_dir;
    const char *seedvc_ref;
} N3k0EngineInitOpts;

/* UTF-8 safe fopen (Windows _wfopen, POSIX fopen) */
FILE *n3k0_fopen_utf8(const char *path, const char *mode);

/* Lifecycle */
N3k0Engine *n3k0_engine_create(const N3k0EngineInitOpts *opts);
void n3k0_engine_destroy(N3k0Engine *e);
void n3k0_engine_reset_dsp(N3k0Engine *e);

/* Audio-thread block processing (mono 48 kHz, BLOCK_SIZE = 256) */
void n3k0_engine_process(N3k0Engine *e, const float *in_256, float *out_256);

/* Thread-safe non-RT parameter setters (per-instance seqlock + atomic RT mirrors) */
int n3k0_engine_set_param_id(N3k0Engine *e, int param_id, double value);
int n3k0_engine_set_param_key(N3k0Engine *e, const char *key, double value);
int n3k0_engine_set_params_id_batch(N3k0Engine *e, const N3k0ParamKv *items, int count);
void n3k0_engine_relearn(N3k0Engine *e);

/* Wait-free audio-thread / offline parameter setters (never locks!) */
int n3k0_engine_set_param_id_rt(N3k0Engine *e, int param_id, double value);
int n3k0_engine_set_param_key_rt(N3k0Engine *e, const char *key, double value);

/* Wait-free atomic RT monitor queries (zero lock / zero pow() on RT loop) */
int n3k0_engine_rt_mon_enable(const N3k0Engine *e);
float n3k0_engine_rt_mon_gain(const N3k0Engine *e);

/* RVC, MeanVC2, PC-NSF, and Seed-VC v2 async load/unload control */
void n3k0_engine_rvc_load_async(N3k0Engine *e, const char *voice, const char *voice2,
                                const char *vec, const char *fcpe, const char *idx_path);
void n3k0_engine_rvc_unload_async(N3k0Engine *e);
void n3k0_engine_mvc_load_async(N3k0Engine *e, const char *dir, const char *ref1,
                                const char *ref2, int preset);
void n3k0_engine_mvc_unload_async(N3k0Engine *e);
void n3k0_engine_pcnsf_load_async(N3k0Engine *e, const char *model_path);
void n3k0_engine_pcnsf_unload_async(N3k0Engine *e);
void n3k0_engine_svc_load_async(N3k0Engine *e, const char *dir, const char *ref_path);
void n3k0_engine_svc_unload_async(N3k0Engine *e);

/* Single source of truth for latency, I/O metadata, telemetry, and offline stats */
unsigned n3k0_engine_calc_dsp_latency(const N3k0Engine *e);
unsigned n3k0_engine_calc_initial_offline_latency(const N3k0Engine *e);
double n3k0_engine_estimate_ready_lat_ms(const N3k0Engine *e, double io_samples);
void n3k0_engine_set_extra_lat_ms(N3k0Engine *e, double extra_lat_ms);
void n3k0_engine_set_io_stats(N3k0Engine *e, double io_lat_samples, uint32_t io_xruns);
int n3k0_engine_can_drop_silence(const N3k0Engine *e);
const float *n3k0_engine_dry_aligned(const N3k0Engine *e);
void n3k0_engine_set_f0dump(N3k0Engine *e, FILE *fp);

/* Returns 1 and writes full snapshot + resets meter accumulators when m_blocks >= 8; else 0.
 * If force != 0, emits whenever m_blocks > 0. */
int n3k0_engine_snapshot_telemetry(N3k0Engine *e, uint64_t seq, int force, N3k0FullTelemetry *out);
/* Compact telemetry snapshot for libn3k0dsp (returns 1 when m_blocks >= 8). */
int n3k0_engine_snapshot_dsp_telemetry(N3k0Engine *e, N3k0Telemetry *out);
/* Populates summary stats for offline CLI DONE line & n3k0_host_process_offline_ex. */
void n3k0_engine_fill_offline_stats(const N3k0Engine *e, N3k0OfflineStats *out);

/* Test hooks for GTCRN async-load zero-gap regression */
int n3k0_engine_gtcrn_is_available(const N3k0Engine *e);
int n3k0_engine_gtcrn_is_active(const N3k0Engine *e);
void n3k0_engine_test_set_gtcrn_available(N3k0Engine *e, int avail);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_ENGINE_INTERNAL_H */

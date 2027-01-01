/* ------------------------------------------------------------------ */
/* N3K0 In-Process Engine Host API (v4.2 / Modular C11)                */
/* Exposes the battle-tested C11 live/offline audio & DSP engine,      */
/* typed parameter IDs, wait-free seqlock telemetry, native device     */
/* enumeration, monitor-targeted sample playback, and parallel offline */
/* DSP processing.                                                     */
/* ------------------------------------------------------------------ */
#ifndef N3K0_ENGINE_API_H
#define N3K0_ENGINE_API_H

#include <stddef.h>
#include <stdint.h>

#include "n3k0_params.h"

#ifdef __cplusplus
extern "C" {
#endif

enum {
    N3K0_EV_READY  = 1,
    N3K0_EV_WARN   = 2,
    N3K0_EV_ERROR  = 3,
    N3K0_EV_EXITED = 4
};

typedef void (*N3k0EventCb)(int kind, const char *msg, void *user);

typedef struct N3k0Host N3k0Host;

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
    const char *rvc_voice;
    const char *rvc_voice2;
    const char *rvc_vec;
    const char *rvc_fcpe;
    const char *rvc_index;
    const char *meanvc_dir;
    const char *meanvc_ref;
    const char *meanvc_ref2;
    const char *pcnsf_model;
    const char *seedvc_dir;
    const char *seedvc_ref;
    const char *const *param_keys;
    const double *param_vals;
    int param_count;
} N3k0HostConfig;

typedef struct {
    uint64_t seq;
    double in_db;
    double in_pk_db;
    double out_db;
    double out_pk_db;
    double gate_gain;
    double f0_hz;
    double f0_est_hz;
    double cur_st;
    int pready;
    double pprog;
    double formant_cur;
    double timbre_est;
    double tprog;
    double gthr_db;
    double noise_db;
    double lvl_gain_db;
    double contour_st;
    double h1_boost_db;
    double lat_ms;
    int backend;       /* 0 = Cepstral, 1 = HNM-PSOLA (neural modes reported via rvc_state/np_state) */
    int vbins;
    int spk_sw;
    double h12_ema;
    double prof_conf;
    int relearn_epoch;
    int np_state;      /* -1 = unavailable/err, 0 = off, 1 = FlashSR active, 2 = PC-NSF active, 3 = PC-NSF loading */
    double f1_hz;
    double f2_hz;
    double denoise;
    int denoise_mode;  /* 0 = Bark, 1 = GTCRN */
    double dn_att_db;
    double comp_gr_db;
    int rvc_state;     /* -1 = err, 0 = off, 1 = active, 2 = loaded, 3 = loading */
    double rvc_ms;
    int rvc_ep;
    int rvc_sr;
    uint32_t io_xruns;
    int spec_valid;
    float spec_pre[32];
    float spec_post[32];
} N3k0FullTelemetry;

typedef struct {
    double at_sec;
    const char *key;
    double val;
} N3k0ScheduledParam;

typedef struct {
    double f0_est;
    double timbre;
    double shift_st;
    double formant;
    double noise_db;
    double gthr_db;
    double lvl_gain_db;
    double sf_voiced;
    double sf_fric;
    double h12_ema;
    double h1_boost_db;
    double ps_voiced;
    double rvc_ms;
    double last_f1;
    double last_f2;
    uint32_t underflows_dry;
    uint32_t ps_underflows;
    uint32_t initial_latency_samples;
    uint32_t final_latency_samples;
    uint32_t latencies_seen[8];
    int latencies_count;
    int backend;    /* 0 = cepstral, 1 = psola, 2 = rvc, 3 = meanvc2, 4 = seedvc2, 5 = pcnsf */
    int ps_lat;
    int vbins;
    int spk_sw;
    int np_ready;
    int gtcrn_ready;
    int rvc_ready;
    int rvc_sr;
} N3k0OfflineStats;

N3k0Host *n3k0_host_start(const N3k0HostConfig *cfg, N3k0EventCb cb, void *user);
/* Stops the live session, joins worker threads, and frees `h` (invalidates pointer).
 * Contract: single external owner calls n3k0_host_stop(h) (concurrent external calls are UB);
 * reentrant calls from inside a live-thread event callback or from a log callback on any thread
 * safely detach/defer teardown until the callback and live thread unwind. All accessors below
 * must precede n3k0_host_stop(h). */
void n3k0_host_stop(N3k0Host *h);
int n3k0_host_is_alive(const N3k0Host *h);
int n3k0_host_set_param_id(N3k0Host *h, int param_id, double val);
int n3k0_host_set_params_id_batch(N3k0Host *h, const N3k0ParamKv *items, int count);
int n3k0_host_param_id_from_key(const char *key);
void n3k0_host_relearn(N3k0Host *h);
void n3k0_host_record_start(N3k0Host *h, const char *wet_path, const char *dry_path);
void n3k0_host_record_stop(N3k0Host *h);
void n3k0_host_rvc_load(N3k0Host *h, const char *voice, const char *voice2,
                        const char *vec, const char *fcpe, const char *index);
void n3k0_host_rvc_unload(N3k0Host *h);
void n3k0_host_meanvc_load(N3k0Host *h, const char *dir, const char *ref1,
                           const char *ref2, int preset);
void n3k0_host_meanvc_unload(N3k0Host *h);
void n3k0_host_pcnsf_load(N3k0Host *h, const char *model_path);
void n3k0_host_pcnsf_unload(N3k0Host *h);
void n3k0_host_seedvc_load(N3k0Host *h, const char *dir, const char *ref_path);
void n3k0_host_seedvc_unload(N3k0Host *h);
int n3k0_host_poll_telemetry(N3k0Host *h, N3k0FullTelemetry *out);

typedef struct {
    size_t tel_size;
    size_t off_size;
    size_t cfg_size;
    size_t kv_size;
    size_t sched_size;
    int param_count;
    size_t off_tel_in_db;
    size_t off_tel_rvc_state;
    size_t off_tel_spec_post;
    size_t off_off_final_lat;
    size_t off_off_rvc_sr;
} N3k0AbiLayout;

/* FFI ABI layout verification helper (used by Rust FFI struct-size/offset assertion tests) */
void n3k0_host_get_abi_layout(N3k0AbiLayout *out);

/* Native zero-fork device enumeration & persistent Linux PulseAudio/PipeWire control */
int n3k0_host_list_linux_devices(char *json_buf, size_t buf_cap);
int n3k0_linux_graph_snapshot(char *json_buf, size_t buf_cap);
uint64_t n3k0_linux_graph_event_seq(void);
int n3k0_linux_set_default_source(const char *source_name);
int n3k0_linux_move_sink_input(uint32_t idx, const char *sink_name);
int n3k0_linux_move_source_output(uint32_t idx, const char *source_name);

/* Thread-safe ONNX Runtime library path & asset resolution hints (Android/Desktop) */
void n3k0_host_set_ort_lib_hint(const char *path);
void n3k0_host_set_asset_dir(const char *dir);
void n3k0_host_set_asset_override(const char *rel_path, const char *target_path);

/* Native in-memory 48 kHz mono f32 sample player (targets selected Monitor Output on Linux & Windows) */
int n3k0_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                         float gain, double start_frac);
void n3k0_sample_stop(void);
int n3k0_sample_is_playing(void);
double n3k0_sample_progress_frac(void);

typedef struct {
    const char *rvc_voice;
    const char *rvc_voice2;
    const char *rvc_vec;
    const char *rvc_fcpe;
    const char *rvc_index;
    const char *meanvc_dir;
    const char *meanvc_ref;
    const char *meanvc_ref2;
    const char *pcnsf_model;
    const char *seedvc_dir;
    const char *seedvc_ref;
} N3k0OfflineModels;

/* Extended offline processor supporting all 5 engines (DSP, PC-NSF, RVC v2, MeanVC2, Seed-VC v2) */
int n3k0_host_process_offline_v2(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const N3k0ScheduledParam *sched, int sched_count,
    const N3k0OfflineModels *models,
    int trim_latency, const volatile int *cancel_flag,
    N3k0OfflineStats *out_stats);

/* Legacy offline processor (ABI-compatible wrapper around n3k0_host_process_offline_v2) */
int n3k0_host_process_offline_ex(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const N3k0ScheduledParam *sched, int sched_count,
    const char *rvc_voice, const char *rvc_voice2, const char *rvc_vec,
    const char *rvc_fcpe, const char *rvc_index,
    int trim_latency, const volatile int *cancel_flag,
    N3k0OfflineStats *out_stats);

/* In-process GTCRN async-load mid-stream transition regression hook (Linux & Windows) */
int n3k0_host_test_gtcrn_async_zero_gap(int *out_max_zero_run, int *out_active);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_ENGINE_API_H */

/* ------------------------------------------------------------------ */
/* N3K0 In-Process Engine Host API (v4.0)                              */
/* Exposes the battle-tested C11 live/offline audio & DSP engine       */
/* directly to the Rust + Slint frontend with zero subprocess IPC.     */
/* ------------------------------------------------------------------ */
#ifndef N3K0_ENGINE_API_H
#define N3K0_ENGINE_API_H

#include <stddef.h>
#include <stdint.h>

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
    int backend;       /* 0 = Cepstral, 1 = HNM-PSOLA */
    int vbins;
    int spk_sw;
    double h12_ema;
    double prof_conf;
    int relearn_epoch;
    int np_state;      /* -1 = unavailable, 0 = off, 1 = active */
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

N3k0Host *n3k0_host_start(const N3k0HostConfig *cfg, N3k0EventCb cb, void *user);
void n3k0_host_stop(N3k0Host *h);
int n3k0_host_is_alive(const N3k0Host *h);
int n3k0_host_set_param(N3k0Host *h, const char *key, double val);
int n3k0_host_set_params_batch(N3k0Host *h, const char *const *keys, const double *vals, int count);
void n3k0_host_relearn(N3k0Host *h);
void n3k0_host_record_start(N3k0Host *h, const char *wet_path, const char *dry_path);
void n3k0_host_record_stop(N3k0Host *h);
void n3k0_host_rvc_load(N3k0Host *h, const char *voice, const char *voice2,
                        const char *vec, const char *fcpe, const char *index);
void n3k0_host_rvc_unload(N3k0Host *h);
int n3k0_host_poll_telemetry(N3k0Host *h, N3k0FullTelemetry *out);

/* Windows WASAPI device list JSON (returns 0 on success, -1 on non-Windows or error) */
int n3k0_host_list_win_devices(char *json_buf, size_t buf_cap);

/* Reentrant isolated offline float32 processor (safe to call while live session runs!) */
int n3k0_host_process_offline_f32(
    const float *in_f32, float *out_f32, size_t n_samples,
    int low_latency, double f0_init, double timbre_init, double h12_init, double conf_init,
    const char *const *param_keys, const double *param_vals, int param_count,
    const char *rvc_voice, const char *rvc_voice2, const char *rvc_vec,
    const char *rvc_fcpe, const char *rvc_index,
    unsigned *out_latency_samples);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_ENGINE_API_H */

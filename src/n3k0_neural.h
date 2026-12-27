/* ------------------------------------------------------------------ */
/* N3K0 Neural Subsystem Interface (GTCRN + FlashSR + RVC v2 ONNX)    */
/* Compiled as a separate TU (`src/n3k0_neural.c`) and completely     */
/* omitted from Pure-DSP builds (`-DN3K0_DSP_PURE_ONLY=1`, e.g. CLAP) */
/* saving >460 KB per plugin instance and removing all ORT linkage.   */
/* ------------------------------------------------------------------ */
#ifndef N3K0_NEURAL_H
#define N3K0_NEURAL_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define N3K0_GT_LAT 1304
#define N3K0_GT_LAT_PIPE 1560
#define N3K0_NP_LAT 1164
#define N3K0_NP_LAT_PIPE 1420
#define N3K0_RVC_OUT_CAP 32768
#define N3K0_RVC_OUT_MASK (N3K0_RVC_OUT_CAP - 1)
#define N3K0_NEURAL_DRY_CAP 131072
#define N3K0_NEURAL_DRY_MASK (N3K0_NEURAL_DRY_CAP - 1)

typedef struct N3k0NeuralCtx N3k0NeuralCtx;

typedef struct {
    int enable;
    double pitch_st;
    double protect;
    double index_rate;
    double rms_mix;
    int chunk_ms;
    int ep_pref;
    int sid;
    int auto_pitch;
    double target_hz;
    double speaker_f0;
    int low_latency;
    double silence_thr;
    double morph;
    int dsp_preroll_hold;
} N3k0RvcCtl;

typedef struct {
    int enable;
    int preset;
    int steps;
    double morph;
    double silence_thr;
    int dsp_preroll_hold;
} N3k0MeanVcCtl;

typedef struct {
    int enable;
    int voice_mode;
    double shift_st;
    double formant;
    double target_hz;
    double speaker_f0;
    double intonation;
    double light;
    int low_latency;
    double silence_thr;
    int dsp_preroll_hold;
} N3k0PcNsfCtl;

typedef struct {
    int enable;
    int steps;
    double cfg;
    int chunk_ms;
    int ep_pref;
    double silence_thr;
    int dsp_preroll_hold;
} N3k0SeedVcCtl;

void n3k0_ort_set_lib_hint(const char *path);
void n3k0_ort_set_asset_dir(const char *dir);
void n3k0_ort_set_asset_override(const char *rel_path, const char *target_path);

N3k0NeuralCtx *n3k0_neural_create(int use_async, int force_np_pipe);
void n3k0_neural_destroy(N3k0NeuralCtx *ctx);

/* GTCRN neural pre-denoiser */
int n3k0_neural_gtcrn_init_sync(N3k0NeuralCtx *ctx, int use_pipe);
void n3k0_neural_gtcrn_start_load_async(N3k0NeuralCtx *ctx);
int n3k0_neural_gtcrn_is_available(const N3k0NeuralCtx *ctx);
int n3k0_neural_gtcrn_is_active(const N3k0NeuralCtx *ctx);
int n3k0_neural_gtcrn_is_dirty(const N3k0NeuralCtx *ctx);
unsigned n3k0_neural_gtcrn_latency(const N3k0NeuralCtx *ctx);
double n3k0_neural_gtcrn_last_att_db(const N3k0NeuralCtx *ctx);
void n3k0_neural_gtcrn_reset(N3k0NeuralCtx *ctx);
int n3k0_neural_gtcrn_prime_async_poll(N3k0NeuralCtx *ctx, const float *ring, uint64_t pos);
void n3k0_neural_gtcrn_process(N3k0NeuralCtx *ctx, float *buf, int n, double strength);
void n3k0_neural_gtcrn_set_available_test(N3k0NeuralCtx *ctx, int avail);

/* FlashSR neural high-band polish */
int n3k0_neural_np_load_sync(N3k0NeuralCtx *ctx);
void n3k0_neural_np_start_load_async(N3k0NeuralCtx *ctx);
int n3k0_neural_np_is_available(const N3k0NeuralCtx *ctx);
int n3k0_neural_np_init_tried(const N3k0NeuralCtx *ctx);
int n3k0_neural_np_active_lat(const N3k0NeuralCtx *ctx);
double n3k0_neural_np_mix(const N3k0NeuralCtx *ctx);
void n3k0_neural_np_set_initial_active(N3k0NeuralCtx *ctx);
void n3k0_neural_np_reset_state(N3k0NeuralCtx *ctx);
void n3k0_neural_np_process(N3k0NeuralCtx *ctx, float *buf, int n, int enable, int voice_mode);
float *n3k0_neural_np_dry_delay_buf(N3k0NeuralCtx *ctx);

/* RVC v2 ONNX Persona voice conversion */
int n3k0_neural_rvc_load_sync(N3k0NeuralCtx *ctx, const char *voice, const char *vec,
                              const char *fcpe, const char *idx_path, const char *voice2,
                              int ep_pref, int chunk_ms, int enable_immediately);
void n3k0_neural_rvc_request_load_async(N3k0NeuralCtx *ctx, const char *voice, const char *vec,
                                        const char *fcpe, const char *idx_path,
                                        const char *voice2, int ep_pref);
void n3k0_neural_rvc_unload_async(N3k0NeuralCtx *ctx);
void n3k0_neural_rvc_reset_stream(N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_is_ready(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_is_loading(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_is_failed(const N3k0NeuralCtx *ctx);
double n3k0_neural_rvc_mix(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_active_chunk_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_pending_chunk_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_pending_hotswap(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_latency_samples(const N3k0NeuralCtx *ctx);
double n3k0_neural_rvc_last_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_ep_active(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_sr(const N3k0NeuralCtx *ctx);
int n3k0_neural_rvc_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                            int n, float cur_viterbi_f0, const N3k0RvcCtl *ctl);
float *n3k0_neural_rvc_dry_ring_buf(N3k0NeuralCtx *ctx);

/* MeanVC2 Zero-Shot Streaming Voice Conversion */
int n3k0_neural_mvc_load_sync(N3k0NeuralCtx *ctx, const char *dir, const char *ref1,
                              const char *ref2, int preset, int ep_pref, int enable_immediately);
void n3k0_neural_mvc_request_load_async(N3k0NeuralCtx *ctx, const char *dir, const char *ref1,
                                        const char *ref2, int preset, int ep_pref);
void n3k0_neural_mvc_unload_async(N3k0NeuralCtx *ctx);
void n3k0_neural_mvc_reset_stream(N3k0NeuralCtx *ctx);
int n3k0_neural_mvc_is_ready(const N3k0NeuralCtx *ctx);
int n3k0_neural_mvc_is_loading(const N3k0NeuralCtx *ctx);
int n3k0_neural_mvc_is_failed(const N3k0NeuralCtx *ctx);
double n3k0_neural_mvc_mix(const N3k0NeuralCtx *ctx);
int n3k0_neural_mvc_pending_hotswap(const N3k0NeuralCtx *ctx);
int n3k0_neural_mvc_latency_samples(const N3k0NeuralCtx *ctx);
double n3k0_neural_mvc_last_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_mvc_ep_active(const N3k0NeuralCtx *ctx);
int n3k0_neural_mvc_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                            int n, const N3k0MeanVcCtl *ctl);

/* PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural Source-Filter */
int n3k0_neural_pcnsf_load_sync(N3k0NeuralCtx *ctx, const char *model_path, int ep_pref,
                                int low_latency, int enable_immediately);
void n3k0_neural_pcnsf_request_load_async(N3k0NeuralCtx *ctx, const char *model_path,
                                          int ep_pref, int low_latency);
void n3k0_neural_pcnsf_unload_async(N3k0NeuralCtx *ctx);
void n3k0_neural_pcnsf_reset_stream(N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_is_ready(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_is_loading(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_is_failed(const N3k0NeuralCtx *ctx);
double n3k0_neural_pcnsf_mix(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_pending_hotswap(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_active_chunk_f(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_pending_chunk_f(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_latency_samples(const N3k0NeuralCtx *ctx);
double n3k0_neural_pcnsf_last_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_ep_active(const N3k0NeuralCtx *ctx);
int n3k0_neural_pcnsf_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                              int n, float cur_viterbi_f0, const N3k0PcNsfCtl *ctl);

/* Seed-VC v2 Ultra-Natural Zero-Shot Streaming */
int n3k0_neural_svc_load_sync(N3k0NeuralCtx *ctx, const char *dir, const char *ref_path,
                              int ep_pref, int chunk_ms, int enable_immediately);
void n3k0_neural_svc_request_load_async(N3k0NeuralCtx *ctx, const char *dir, const char *ref_path,
                                        int ep_pref, int chunk_ms);
void n3k0_neural_svc_unload_async(N3k0NeuralCtx *ctx);
void n3k0_neural_svc_reset_stream(N3k0NeuralCtx *ctx);
int n3k0_neural_svc_is_ready(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_is_loading(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_is_failed(const N3k0NeuralCtx *ctx);
double n3k0_neural_svc_mix(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_pending_hotswap(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_active_chunk_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_pending_chunk_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_latency_samples(const N3k0NeuralCtx *ctx);
double n3k0_neural_svc_last_ms(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_ep_active(const N3k0NeuralCtx *ctx);
int n3k0_neural_svc_process(N3k0NeuralCtx *ctx, const float *in48, float *out48, float *mix_out,
                            int n, const N3k0SeedVcCtl *ctl);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_NEURAL_H */

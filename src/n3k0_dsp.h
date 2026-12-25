/* ------------------------------------------------------------------ */
/* libn3k0dsp — Reentrant C API wrapper around the N3K0 DSP engine     */
/* Enables embedding in DAW plugins (CLAP/VST3), OBS filters, and      */
/* external hosts with zero duplication of core DSP code.              */
/* ------------------------------------------------------------------ */
#ifndef N3K0_DSP_H
#define N3K0_DSP_H

#include <stdint.h>

#include "n3k0_params.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct N3k0Dsp N3k0Dsp;

typedef struct {
    double in_db;
    double out_db;
    double f0_hz;
    double f0_est_hz;
    double applied_st;
    double applied_formant;
    double latency_ms;
    double gate_gain;
    double comp_gr_db;
    int voiced;
} N3k0Telemetry;

N3k0Dsp *n3k0_dsp_create(int low_latency);
void n3k0_dsp_destroy(N3k0Dsp *d);
void n3k0_dsp_reset(N3k0Dsp *d);
/* Thread-safety contract:
 * - Use `n3k0_dsp_set_param[_id]` for non-RT callers (or while inactive), OR
 *   `n3k0_dsp_set_param[_id]_rt` exclusively on the audio thread during active processing.
 *   Do not mix both while processing is active, as a non-RT publish snapshots the full parameter block. */
int n3k0_dsp_set_param(N3k0Dsp *d, const char *key, double value);
int n3k0_dsp_set_param_rt(N3k0Dsp *d, const char *key, double value);
int n3k0_dsp_set_param_id(N3k0Dsp *d, int param_id, double value);
int n3k0_dsp_set_param_id_rt(N3k0Dsp *d, int param_id, double value);
void n3k0_dsp_process_block(N3k0Dsp *d, const float *in_mono_256, float *out_mono_256);
unsigned n3k0_dsp_get_latency_samples(const N3k0Dsp *d);
void n3k0_dsp_get_telemetry(N3k0Dsp *d, N3k0Telemetry *out);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_DSP_H */

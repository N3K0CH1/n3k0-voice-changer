/* ------------------------------------------------------------------ */
/* N3K0 Zero-Global Live Audio Session (`N3k0Session`)                */
/* Encapsulates per-session N3k0Engine, async wet/dry WAV recorders,  */
/* platform live audio handle (Linux PW/PA or Windows WASAPI+AEC3),   */
/* and thread-safe stop/wake coordination.                            */
/* ------------------------------------------------------------------ */
#ifndef N3K0_SESSION_H
#define N3K0_SESSION_H

#include <stddef.h>
#include <stdint.h>

#include "n3k0_params.h"
#include "n3k0_engine_internal.h"

#ifdef __cplusplus
extern "C" {
#endif

enum {
    N3K0_SESS_READY = 1,
    N3K0_SESS_WARN  = 2,
    N3K0_SESS_ERROR = 3
};

typedef struct N3k0Session N3k0Session;
typedef void (*N3k0SessEventFn)(int kind, const char *msg, void *user);
typedef void (*N3k0SessMeterFn)(N3k0Engine *e, void *user);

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
    Params initial_params;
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
    N3k0SessEventFn on_event;
    N3k0SessMeterFn on_meter;
    void *user;
} N3k0SessionConfig;

N3k0Session *n3k0_session_create(const N3k0SessionConfig *cfg);
int n3k0_session_run(N3k0Session *s);
void n3k0_session_request_stop(N3k0Session *s);
/* Async-signal-safe stop wakeup (for POSIX SIGINT/SIGTERM handlers in CLI). */
void n3k0_session_signal_stop(N3k0Session *s);
void n3k0_session_destroy(N3k0Session *s);

/* Thread-safe live controls (safe before and during n3k0_session_run) */
int n3k0_session_set_param_id(N3k0Session *s, int param_id, double val);
int n3k0_session_set_param_key(N3k0Session *s, const char *key, double val);
int n3k0_session_set_params_id_batch(N3k0Session *s, const N3k0ParamKv *items, int count);
void n3k0_session_relearn(N3k0Session *s);
void n3k0_session_record_start_pair(N3k0Session *s, const char *wet_path, const char *dry_path);
void n3k0_session_record_start_wet(N3k0Session *s, const char *wet_path);
void n3k0_session_record_start_dry(N3k0Session *s, const char *dry_path);
void n3k0_session_record_stop(N3k0Session *s);
void n3k0_session_rvc_load(N3k0Session *s, const char *voice, const char *voice2,
                           const char *vec, const char *fcpe, const char *idx_path);
void n3k0_session_rvc_unload(N3k0Session *s);
void n3k0_session_meanvc_load(N3k0Session *s, const char *dir, const char *ref1,
                              const char *ref2, int preset);
void n3k0_session_meanvc_unload(N3k0Session *s);
void n3k0_session_pcnsf_load(N3k0Session *s, const char *model_path);
void n3k0_session_pcnsf_unload(N3k0Session *s);
void n3k0_session_seedvc_load(N3k0Session *s, const char *dir, const char *ref_path);
void n3k0_session_seedvc_unload(N3k0Session *s);
int n3k0_session_is_running(const N3k0Session *s);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_SESSION_H */

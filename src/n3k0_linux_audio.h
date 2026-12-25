/* ------------------------------------------------------------------ */
/* N3K0 Linux Real-Time Audio & Persistent libpulse Control Interface */
/* ------------------------------------------------------------------ */
#ifndef N3K0_LINUX_AUDIO_IF_H
#define N3K0_LINUX_AUDIO_IF_H

#include <signal.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct LinuxAudio LinuxAudio;

#ifndef _WIN32
LinuxAudio *n3k0_la_open(const char *in_dev, const char *out_dev, const char *mon_dev,
                         int low_latency, int echo_cancel, int *out_rc,
                         char *err_buf, size_t err_cap);
int n3k0_la_is_pipewire(const LinuxAudio *la);
int n3k0_la_wait_block(LinuxAudio *la, float *in_dst, int allow_silence_drop,
                       volatile sig_atomic_t *running);
void n3k0_la_push_out(LinuxAudio *la, const float *out_src, int mon_on, float mon_gain);
double n3k0_la_io_lat_samples(const LinuxAudio *la);
uint32_t n3k0_la_xruns(const LinuxAudio *la);
void n3k0_la_wake(LinuxAudio *la);
void n3k0_la_wake_signal_safe(LinuxAudio *la);
void n3k0_la_close(LinuxAudio *la);
void n3k0_la_boost_dsp_thread(void);
void n3k0_la_sanitize_virtual_prefix(char *out, size_t cap);

/* Persistent native libpulse control & graph introspection */
int n3k0_la_list_devices_json(char *json_buf, size_t buf_cap);
int n3k0_la_graph_snapshot_json(char *json_buf, size_t buf_cap);
uint64_t n3k0_la_graph_event_seq(void);
int n3k0_la_set_default_source(const char *source_name);
int n3k0_la_move_sink_input(uint32_t idx, const char *sink_name);
int n3k0_la_move_source_output(uint32_t idx, const char *source_name);

/* Native monitor-targeted in-memory sample player */
int n3k0_la_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                            float gain, double start_frac);
void n3k0_la_sample_stop(void);
int n3k0_la_sample_is_playing(void);
double n3k0_la_sample_progress_frac(void);
#endif /* !_WIN32 */

#ifdef __cplusplus
}
#endif

#endif /* N3K0_LINUX_AUDIO_IF_H */

/* ------------------------------------------------------------------ */
/* N3K0 Android Real-Time Audio Backend (NDK AAudio + Bridge SPSC)    */
/* Implements the exact n3k0_la_* contract consumed by n3k0_session.c */
/* plus lock-free external push/pull I/O for UID 2000 AudioPolicy     */
/* injection (`bridge:injector` / `bridge:call_redirect`).            */
/* ------------------------------------------------------------------ */
#ifndef N3K0_ANDROID_AUDIO_H
#define N3K0_ANDROID_AUDIO_H

#include <signal.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct LinuxAudio LinuxAudio;

#ifdef __ANDROID__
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
int n3k0_la_wake_fd(const LinuxAudio *la);
void n3k0_la_close(LinuxAudio *la);
void n3k0_la_boost_dsp_thread(void);
void n3k0_la_sanitize_virtual_prefix(char *out, size_t cap);

/* Stubs for Linux-only graph APIs (Android uses Kotlin AudioDeviceCallback) */
int n3k0_la_list_devices_json(char *json_buf, size_t buf_cap);
int n3k0_la_graph_snapshot_json(char *json_buf, size_t buf_cap);
uint64_t n3k0_la_graph_event_seq(void);
int n3k0_la_set_default_source(const char *source_name);
int n3k0_la_move_sink_input(uint32_t idx, const char *sink_name);
int n3k0_la_move_source_output(uint32_t idx, const char *source_name);

/* Native AAudio in-memory 48 kHz mono f32 sample player (Test Lab) */
int n3k0_la_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                            float gain, double start_frac);
void n3k0_la_sample_stop(void);
int n3k0_la_sample_is_playing(void);
double n3k0_la_sample_progress_frac(void);

/* Android External Bridge Push/Pull API (UID 2000 AudioPolicy / Call Redirect) */
void n3k0_android_bridge_push_input(const float *pcm, size_t n_frames, int sample_rate);
size_t n3k0_android_bridge_pop_output(float *dst, size_t n_frames, int target_sample_rate);
void n3k0_android_bridge_set_monitor_allowed(int allowed);
int n3k0_android_bridge_get_capture_sr(void);
void n3k0_android_bridge_set_capture_sr(int sample_rate);
void n3k0_android_bridge_set_capture_silenced(int silenced);
int n3k0_android_bridge_is_capture_silenced(void);
#endif /* __ANDROID__ */

#ifdef __cplusplus
}
#endif

#endif /* N3K0_ANDROID_AUDIO_H */

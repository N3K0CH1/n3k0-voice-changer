/* ------------------------------------------------------------------ */
/* N3K0 Windows WASAPI + AEC3 + Sample Player Interface               */
/* Encapsulates all session rings & devices inside WinAudioSession    */
/* passed via miniaudio pUserData (zero static session globals!).     */
/* ------------------------------------------------------------------ */
#ifndef N3K0_WIN_AUDIO_H
#define N3K0_WIN_AUDIO_H

#include <signal.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct WinAudioSession WinAudioSession;
typedef void (*N3k0WinWarnFn)(const char *msg, void *user);

#ifdef _WIN32
WinAudioSession *n3k0_win_audio_open(const char *in_dev, const char *out_dev, const char *mon_dev,
                                     int low_latency, int echo_cancel, N3k0WinWarnFn warn_cb,
                                     void *warn_user, int *out_rc, char *err_buf, size_t err_cap);
int n3k0_win_audio_has_aec(const WinAudioSession *wa);
/* Returns 0 on block ready, 1 on stop requested, -5 on mic disconnect, -6 on out disconnect. */
int n3k0_win_audio_wait_block(WinAudioSession *wa, float *in_256, int allow_silence_drop,
                              volatile sig_atomic_t *running, N3k0WinWarnFn warn_cb,
                              void *warn_user, int *out_aec_lost);
void n3k0_win_audio_push_out(WinAudioSession *wa, const float *out_256, int mon_on, float mon_gain);
double n3k0_win_audio_io_lat_samples(const WinAudioSession *wa);
uint32_t n3k0_win_audio_xruns(const WinAudioSession *wa);
void n3k0_win_audio_wake(WinAudioSession *wa);
void n3k0_win_audio_close(WinAudioSession *wa);

int n3k0_win_list_devices_json(char *json_buf, size_t buf_cap);
int n3k0_win_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                             float gain, double start_frac);
void n3k0_win_sample_stop(void);
int n3k0_win_sample_is_playing(void);
double n3k0_win_sample_progress_frac(void);
void n3k0_win_utf8_argv(int *argc_out, char ***argv_out);
#endif /* _WIN32 */

#ifdef __cplusplus
}
#endif

#endif /* N3K0_WIN_AUDIO_H */

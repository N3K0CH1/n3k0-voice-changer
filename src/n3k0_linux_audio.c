/* ------------------------------------------------------------------ */
/* N3K0 Linux Real-Time Audio Translation Unit                        */
/* Compiles src/linux_audio.h once per binary with clean C exports.   */
/* ------------------------------------------------------------------ */
#ifndef _WIN32
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include "n3k0_params.h"
#include "linux_audio.h"
#include "n3k0_linux_audio.h"

LinuxAudio *n3k0_la_open(const char *in_dev, const char *out_dev, const char *mon_dev,
                         int low_latency, int echo_cancel, int *out_rc,
                         char *err_buf, size_t err_cap) {
    if (err_buf && err_cap > 0) err_buf[0] = '\0';
    LinuxAudio *la = (LinuxAudio *)calloc(1, sizeof(LinuxAudio));
    if (!la) {
        if (out_rc) *out_rc = 4;
        if (err_buf && err_cap > 0) snprintf(err_buf, err_cap, "out of memory allocating LinuxAudio");
        return NULL;
    }
    int rc = linux_audio_open(la, in_dev, out_dev, mon_dev, low_latency, echo_cancel);
    if (out_rc) *out_rc = rc;
    if (rc != 0) {
        if (err_buf && err_cap > 0) {
            snprintf(err_buf, err_cap, "%s",
                     la->err_msg[0] ? la->err_msg : "could not open PipeWire/PulseAudio streams");
        }
        free(la);
        return NULL;
    }
    return la;
}

int n3k0_la_is_pipewire(const LinuxAudio *la) {
    return (la && la->backend == LA_PIPEWIRE) ? 1 : 0;
}

int n3k0_la_wait_block(LinuxAudio *la, float *in_dst, int allow_silence_drop,
                       volatile sig_atomic_t *running) {
    return linux_audio_wait_block(la, in_dst, allow_silence_drop, running);
}

void n3k0_la_push_out(LinuxAudio *la, const float *out_src, int mon_on, float mon_gain) {
    linux_audio_push_out(la, out_src, mon_on, mon_gain);
}

double n3k0_la_io_lat_samples(const LinuxAudio *la) {
    return linux_audio_io_lat_samples(la);
}

uint32_t n3k0_la_xruns(const LinuxAudio *la) {
    return linux_audio_xruns(la);
}

void n3k0_la_wake(LinuxAudio *la) {
    linux_audio_wake(la);
}

void n3k0_la_wake_signal_safe(LinuxAudio *la) {
    if (la && la->wake_fd >= 0) {
        uint64_t one = 1;
        ssize_t r = write(la->wake_fd, &one, sizeof(one));
        (void)r;
    }
}

void n3k0_la_close(LinuxAudio *la) {
    if (!la) return;
    linux_audio_close(la);
    free(la);
}

void n3k0_la_boost_dsp_thread(void) {
    n3k0_linux_boost_dsp_thread();
}

void n3k0_la_sanitize_virtual_prefix(char *out, size_t cap) {
    la_sanitize_virtual_prefix(out, cap);
}

int n3k0_la_list_devices_json(char *json_buf, size_t buf_cap) {
    return la_list_linux_devices_json(json_buf, buf_cap);
}

int n3k0_la_graph_snapshot_json(char *json_buf, size_t buf_cap) {
    return la_linux_graph_snapshot_json(json_buf, buf_cap);
}

uint64_t n3k0_la_graph_event_seq(void) {
    return la_linux_graph_event_seq();
}

int n3k0_la_set_default_source(const char *source_name) {
    return la_linux_set_default_source(source_name);
}

int n3k0_la_move_sink_input(uint32_t idx, const char *sink_name) {
    return la_linux_move_sink_input(idx, sink_name);
}

int n3k0_la_move_source_output(uint32_t idx, const char *source_name) {
    return la_linux_move_source_output(idx, source_name);
}

int n3k0_la_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                            float gain, double start_frac) {
    return la_sample_play_f32(pcm, n_samples, device_name, gain, start_frac);
}

void n3k0_la_sample_stop(void) {
    la_sample_stop();
}

int n3k0_la_sample_is_playing(void) {
    return la_sample_is_playing();
}

double n3k0_la_sample_progress_frac(void) {
    return la_sample_progress_frac();
}

#else
typedef int n3k0_linux_audio_windows_stub;
#endif

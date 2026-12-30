/* ------------------------------------------------------------------ */
/* Linux Real-Time Audio Backend (v3.0.2)                              */
/*                                                                     */
/* 1. Primary: Native libpipewire-0.3.so.0 via dlopen (zero -devel     */
/*    headers required!). Runs capture/playback/monitor inside         */
/*    PipeWire's RTKit SCHED_RR/SCHED_FIFO graph via zero-copy memfd   */
/*    buffers, completely bypassing pipewire-pulse's multi-second      */
/*    capture queue and underrun tlength inflation ratchet.            */
/* 2. Fallback: Async libpulse.so.0 (pa_threaded_mainloop + pa_stream) */
/*    for legacy PulseAudio systems, draining capture packets directly */
/*    into bounded RtRing buffers and shrinking inflated tlength back  */
/*    automatically via pa_stream_set_buffer_attr().                   */
/* 3. RTKit Priority Boost: calls org.freedesktop.RealtimeKit1         */
/*    MakeThreadHighPriority(tid, -15) via dlopen("libdbus-1.so.3")    */
/*    so heavy games/compilers don't preempt the DSP thread.           */
/* ------------------------------------------------------------------ */
#ifndef N3K0_LINUX_AUDIO_H
#define N3K0_LINUX_AUDIO_H

#ifndef _WIN32

#include <dlfcn.h>
#include <errno.h>
#include <math.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <time.h>
#include "n3k0_params.h"
#include <unistd.h>

#include "rt_ring.h"
#include "n3k0_log.h"

static inline int64_t la_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000LL + (int64_t)(ts.tv_nsec / 1000000L);
}

static inline void la_wake_fd(int fd) {
    if (fd >= 0) {
        uint64_t one = 1;
        ssize_t r = write(fd, &one, sizeof(one));
        (void)r;
    }
}

static inline void la_drain_fd(int fd) {
    if (fd >= 0) {
        uint64_t v = 0;
        ssize_t r = read(fd, &v, sizeof(v));
        (void)r;
    }
}

/* ------------------------------------------------------------------ */
/* RTKit High-Priority Thread Boost (no root / no ulimit -r needed)    */
/* ------------------------------------------------------------------ */
static void n3k0_linux_boost_dsp_thread(void) {
    int boosted = 0;
    void *dh = dlopen("libdbus-1.so.3", RTLD_NOW);
    if (dh) {
        typedef struct {
            const char *name;
            const char *msg;
            unsigned int dummy[5];
            void *pad;
        } DBusErrLite;
        void (*d_err_init)(DBusErrLite *) = (void (*)(DBusErrLite *))dlsym(dh, "dbus_error_init");
        void (*d_err_free)(DBusErrLite *) = (void (*)(DBusErrLite *))dlsym(dh, "dbus_error_free");
        void *(*d_bus_priv)(int, DBusErrLite *) = (void *(*)(int, DBusErrLite *))dlsym(dh, "dbus_bus_get_private");
        void *(*d_msg_call)(const char *, const char *, const char *, const char *) =
            (void *(*)(const char *, const char *, const char *, const char *))dlsym(dh, "dbus_message_new_method_call");
        int (*d_msg_append)(void *, int, ...) = (int (*)(void *, int, ...))dlsym(dh, "dbus_message_append_args");
        void *(*d_send_block)(void *, void *, int, DBusErrLite *) =
            (void *(*)(void *, void *, int, DBusErrLite *))dlsym(dh, "dbus_connection_send_with_reply_and_block");
        void (*d_msg_unref)(void *) = (void (*)(void *))dlsym(dh, "dbus_message_unref");
        void (*d_conn_close)(void *) = (void (*)(void *))dlsym(dh, "dbus_connection_close");
        void (*d_conn_unref)(void *) = (void (*)(void *))dlsym(dh, "dbus_connection_unref");
        if (d_err_init && d_err_free && d_bus_priv && d_msg_call && d_msg_append && d_send_block &&
            d_msg_unref && d_conn_close && d_conn_unref) {
            DBusErrLite err;
            d_err_init(&err);
            void *conn = d_bus_priv(1 /* DBUS_BUS_SYSTEM */, &err);
            if (conn) {
                void *msg = d_msg_call("org.freedesktop.RealtimeKit1", "/org/freedesktop/RealtimeKit1",
                                       "org.freedesktop.RealtimeKit1", "MakeThreadHighPriority");
                if (msg) {
                    uint64_t tid = (uint64_t)syscall(SYS_gettid);
                    int32_t prio = -15;
                    if (d_msg_append(msg, (int)'t', &tid, (int)'i', &prio, 0)) {
                        void *rep = d_send_block(conn, msg, 400, &err);
                        if (rep) {
                            boosted = 1;
                            d_msg_unref(rep);
                        }
                    }
                    d_msg_unref(msg);
                }
                d_conn_close(conn);
                d_conn_unref(conn);
            }
            d_err_free(&err);
        }
        dlclose(dh);
    }
    if (!boosted) (void)setpriority(PRIO_PROCESS, 0, -10);
}

/* ------------------------------------------------------------------ */
/* Frozen PipeWire 0.3 / SPA 0.2 C ABI (runtime dlopen, zero headers)  */
/* ------------------------------------------------------------------ */
enum {
    N3K0_PW_DIR_INPUT = 0,
    N3K0_PW_DIR_OUTPUT = 1,
    N3K0_PW_FLAG_AUTOCONNECT = (1 << 0),
    N3K0_PW_FLAG_MAP_BUFFERS = (1 << 2),
    N3K0_PW_FLAG_RT_PROCESS = (1 << 4),
    N3K0_PW_STATE_ERROR = -1,
    N3K0_PW_STATE_UNCONNECTED = 0,
    N3K0_PW_STATE_CONNECTING = 1,
    N3K0_PW_STATE_PAUSED = 2,
    N3K0_PW_STATE_STREAMING = 3,
};

struct n3k0_spa_chunk {
    uint32_t offset;
    uint32_t size;
    int32_t stride;
    int32_t flags;
};
struct n3k0_spa_data {
    uint32_t type;
    uint32_t flags;
    int64_t fd;
    uint32_t mapoffset;
    uint32_t maxsize;
    void *data;
    struct n3k0_spa_chunk *chunk;
};
struct n3k0_spa_buffer {
    uint32_t n_metas;
    uint32_t n_datas;
    void *metas;
    struct n3k0_spa_data *datas;
};
struct n3k0_pw_buffer {
    struct n3k0_spa_buffer *buffer;
    void *user_data;
    uint64_t size;
    uint64_t requested;
};

struct n3k0_spa_pod {
    uint32_t size;
    uint32_t type;
};
struct n3k0_spa_pod_prop_u32 {
    uint32_t key;
    uint32_t flags;
    uint32_t size;
    uint32_t type;
    uint32_t val;
    uint32_t pad;
};
struct n3k0_spa_audio_fmt_pod {
    struct n3k0_spa_pod pod;
    uint32_t obj_type;
    uint32_t obj_id;
    struct n3k0_spa_pod_prop_u32 media_type;
    struct n3k0_spa_pod_prop_u32 media_subtype;
    struct n3k0_spa_pod_prop_u32 format;
    struct n3k0_spa_pod_prop_u32 rate;
    struct n3k0_spa_pod_prop_u32 channels;
};

struct n3k0_pw_stream_events {
    uint32_t version;
    void (*destroy)(void *data);
    void (*state_changed)(void *data, int old_s, int new_s, const char *err);
    void (*control_info)(void *data, uint32_t id, const void *ctrl);
    void (*io_changed)(void *data, uint32_t id, void *area, uint32_t size);
    void (*param_changed)(void *data, uint32_t id, const struct n3k0_spa_pod *param);
    void (*add_buffer)(void *data, struct n3k0_pw_buffer *b);
    void (*remove_buffer)(void *data, struct n3k0_pw_buffer *b);
    void (*process)(void *data);
    void (*drained)(void *data);
    void (*command)(void *data, const void *cmd);
    void (*trigger_done)(void *data);
};

typedef struct {
    void *dl;
    void (*init)(int *, char ***);
    void (*deinit)(void);
    void *(*tloop_new)(const char *, const void *);
    void *(*tloop_get_loop)(void *);
    int (*tloop_start)(void *);
    void (*tloop_stop)(void *);
    void (*tloop_lock)(void *);
    void (*tloop_unlock)(void *);
    void (*tloop_destroy)(void *);
    void *(*props_new)(const char *, ...);
    int (*props_set)(void *, const char *, const char *);
    void *(*stream_new_simple)(void *, const char *, void *, const struct n3k0_pw_stream_events *, void *);
    int (*stream_connect)(void *, int, uint32_t, int, const struct n3k0_spa_pod **, uint32_t);
    struct n3k0_pw_buffer *(*stream_dequeue)(void *);
    int (*stream_queue)(void *, struct n3k0_pw_buffer *);
    void (*stream_destroy)(void *);
    const char *(*get_library_version)(void);
    int has_requested; /* pw_buffer::requested added in PipeWire 0.3.50 */
} PwApi;

static void n3k0_build_pw_fmt_pod(struct n3k0_spa_audio_fmt_pod *p, uint32_t rate, uint32_t ch) {
#if defined(__BYTE_ORDER__) && defined(__ORDER_BIG_ENDIAN__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    const uint32_t f32_id = 0x11cu; /* SPA_AUDIO_FORMAT_F32_BE */
#else
    const uint32_t f32_id = 0x11bu; /* SPA_AUDIO_FORMAT_F32_LE */
#endif
    memset(p, 0, sizeof(*p));
    p->pod.size = (uint32_t)(sizeof(*p) - sizeof(struct n3k0_spa_pod));
    p->pod.type = 15u;       /* SPA_TYPE_Object */
    p->obj_type = 0x40003u;  /* SPA_TYPE_OBJECT_Format */
    p->obj_id = 3u;          /* SPA_PARAM_EnumFormat */
    p->media_type = (struct n3k0_spa_pod_prop_u32){1u, 0u, 4u, 3u, 1u, 0u};
    p->media_subtype = (struct n3k0_spa_pod_prop_u32){2u, 0u, 4u, 3u, 1u, 0u};
    p->format = (struct n3k0_spa_pod_prop_u32){0x10001u, 0u, 4u, 3u, f32_id, 0u};
    p->rate = (struct n3k0_spa_pod_prop_u32){0x10003u, 0u, 4u, 4u, rate, 0u};
    p->channels = (struct n3k0_spa_pod_prop_u32){0x10004u, 0u, 4u, 4u, ch, 0u};
}

static int n3k0_load_pw_api(PwApi *a) {
    memset(a, 0, sizeof(*a));
    a->dl = dlopen("libpipewire-0.3.so.0", RTLD_NOW);
    if (!a->dl) return -1;
    a->init = (void (*)(int *, char ***))dlsym(a->dl, "pw_init");
    a->deinit = (void (*)(void))dlsym(a->dl, "pw_deinit");
    a->tloop_new = (void *(*)(const char *, const void *))dlsym(a->dl, "pw_thread_loop_new");
    a->tloop_get_loop = (void *(*)(void *))dlsym(a->dl, "pw_thread_loop_get_loop");
    a->tloop_start = (int (*)(void *))dlsym(a->dl, "pw_thread_loop_start");
    a->tloop_stop = (void (*)(void *))dlsym(a->dl, "pw_thread_loop_stop");
    a->tloop_lock = (void (*)(void *))dlsym(a->dl, "pw_thread_loop_lock");
    a->tloop_unlock = (void (*)(void *))dlsym(a->dl, "pw_thread_loop_unlock");
    a->tloop_destroy = (void (*)(void *))dlsym(a->dl, "pw_thread_loop_destroy");
    a->props_new = (void *(*)(const char *, ...))dlsym(a->dl, "pw_properties_new");
    a->props_set = (int (*)(void *, const char *, const char *))dlsym(a->dl, "pw_properties_set");
    a->stream_new_simple = (void *(*)(void *, const char *, void *, const struct n3k0_pw_stream_events *, void *))
        dlsym(a->dl, "pw_stream_new_simple");
    a->stream_connect = (int (*)(void *, int, uint32_t, int, const struct n3k0_spa_pod **, uint32_t))
        dlsym(a->dl, "pw_stream_connect");
    a->stream_dequeue = (struct n3k0_pw_buffer *(*)(void *))dlsym(a->dl, "pw_stream_dequeue_buffer");
    a->stream_queue = (int (*)(void *, struct n3k0_pw_buffer *))dlsym(a->dl, "pw_stream_queue_buffer");
    a->stream_destroy = (void (*)(void *))dlsym(a->dl, "pw_stream_destroy");
    a->get_library_version = (const char *(*)(void))dlsym(a->dl, "pw_get_library_version");
    if (!a->init || !a->deinit || !a->tloop_new || !a->tloop_get_loop || !a->tloop_start || !a->tloop_stop ||
        !a->tloop_lock || !a->tloop_unlock || !a->tloop_destroy || !a->props_new || !a->props_set ||
        !a->stream_new_simple || !a->stream_connect || !a->stream_dequeue || !a->stream_queue || !a->stream_destroy) {
        dlclose(a->dl);
        memset(a, 0, sizeof(*a));
        return -1;
    }
    a->has_requested = 0;
    if (a->get_library_version) {
        const char *ver = a->get_library_version();
        unsigned maj = 0, min = 0, mic = 0;
        if (ver && sscanf(ver, "%u.%u.%u", &maj, &min, &mic) >= 3) {
            a->has_requested = (maj > 0u || (maj == 0u && (min > 3u || (min == 3u && mic >= 50u)))) ? 1 : 0;
        }
    }
    return 0;
}

/* ------------------------------------------------------------------ */
/* Frozen PulseAudio Async ABI (fallback if PipeWire unavailable)      */
/* ------------------------------------------------------------------ */
enum {
    N3K0_PA_SAMPLE_F32LE = 5,
    N3K0_PA_CTX_READY = 4,
    N3K0_PA_CTX_FAILED = 5,
    N3K0_PA_CTX_TERMINATED = 6,
    N3K0_PA_ST_READY = 2,
    N3K0_PA_ST_FAILED = 3,
    N3K0_PA_ST_TERMINATED = 4,
    N3K0_PA_FLAG_INTERP = 0x0002,
    N3K0_PA_FLAG_AUTO_TIME = 0x0008,
    N3K0_PA_FLAG_DONT_MOVE = 0x0200,
    N3K0_PA_FLAG_ADJ_LAT = 0x2000,
    N3K0_PA_FLAG_EARLY_REQ = 0x4000,
    N3K0_PA_SEEK_REL = 0,
};

typedef struct {
    int format;
    uint32_t rate;
    uint8_t channels;
} N3k0PaSpec;

typedef struct {
    uint32_t maxlength, tlength, prebuf, minreq, fragsize;
} N3k0PaBufAttr;

typedef struct {
    void *dl;
    void *(*ml_new)(void);
    int (*ml_start)(void *);
    void (*ml_stop)(void *);
    void (*ml_lock)(void *);
    void (*ml_unlock)(void *);
    void (*ml_wait)(void *);
    void (*ml_signal)(void *, int);
    void (*ml_free)(void *);
    void *(*ml_get_api)(void *);
    void *(*ctx_new)(void *, const char *);
    void (*ctx_set_state_cb)(void *, void (*)(void *, void *), void *);
    int (*ctx_connect)(void *, const char *, int, const void *);
    int (*ctx_get_state)(void *);
    void (*ctx_disconnect)(void *);
    void (*ctx_unref)(void *);
    int (*ctx_errno)(void *);
    const char *(*strerror_fn)(int);
    void *(*st_new)(void *, const char *, const N3k0PaSpec *, const void *);
    void (*st_set_state_cb)(void *, void (*)(void *, void *), void *);
    void (*st_set_read_cb)(void *, void (*)(void *, size_t, void *), void *);
    void (*st_set_write_cb)(void *, void (*)(void *, size_t, void *), void *);
    void (*st_set_attr_cb)(void *, void (*)(void *, void *), void *);
    int (*st_connect_rec)(void *, const char *, const N3k0PaBufAttr *, int);
    int (*st_connect_play)(void *, const char *, const N3k0PaBufAttr *, int, const void *, void *);
    int (*st_get_state)(void *);
    int (*st_peek)(void *, const void **, size_t *);
    int (*st_drop)(void *);
    size_t (*st_readable)(void *);
    int (*st_write)(void *, const void *, size_t, void (*)(void *), int64_t, int);
    const N3k0PaBufAttr *(*st_get_attr)(void *);
    void *(*st_set_attr)(void *, const N3k0PaBufAttr *, void (*)(void *, int, void *), void *);
    int (*st_disconnect)(void *);
    void (*st_unref)(void *);
    void (*op_cancel)(void *);
    void (*op_unref)(void *);
} PaAsyncApi;

static int n3k0_load_pa_async_api(PaAsyncApi *a) {
    memset(a, 0, sizeof(*a));
    a->dl = dlopen("libpulse.so.0", RTLD_NOW);
    if (!a->dl) return -1;
    a->ml_new = (void *(*)(void))dlsym(a->dl, "pa_threaded_mainloop_new");
    a->ml_start = (int (*)(void *))dlsym(a->dl, "pa_threaded_mainloop_start");
    a->ml_stop = (void (*)(void *))dlsym(a->dl, "pa_threaded_mainloop_stop");
    a->ml_lock = (void (*)(void *))dlsym(a->dl, "pa_threaded_mainloop_lock");
    a->ml_unlock = (void (*)(void *))dlsym(a->dl, "pa_threaded_mainloop_unlock");
    a->ml_wait = (void (*)(void *))dlsym(a->dl, "pa_threaded_mainloop_wait");
    a->ml_signal = (void (*)(void *, int))dlsym(a->dl, "pa_threaded_mainloop_signal");
    a->ml_free = (void (*)(void *))dlsym(a->dl, "pa_threaded_mainloop_free");
    a->ml_get_api = (void *(*)(void *))dlsym(a->dl, "pa_threaded_mainloop_get_api");
    a->ctx_new = (void *(*)(void *, const char *))dlsym(a->dl, "pa_context_new");
    a->ctx_set_state_cb = (void (*)(void *, void (*)(void *, void *), void *))dlsym(a->dl, "pa_context_set_state_callback");
    a->ctx_connect = (int (*)(void *, const char *, int, const void *))dlsym(a->dl, "pa_context_connect");
    a->ctx_get_state = (int (*)(void *))dlsym(a->dl, "pa_context_get_state");
    a->ctx_disconnect = (void (*)(void *))dlsym(a->dl, "pa_context_disconnect");
    a->ctx_unref = (void (*)(void *))dlsym(a->dl, "pa_context_unref");
    a->ctx_errno = (int (*)(void *))dlsym(a->dl, "pa_context_errno");
    a->strerror_fn = (const char *(*)(int))dlsym(a->dl, "pa_strerror");
    a->st_new = (void *(*)(void *, const char *, const N3k0PaSpec *, const void *))dlsym(a->dl, "pa_stream_new");
    a->st_set_state_cb = (void (*)(void *, void (*)(void *, void *), void *))dlsym(a->dl, "pa_stream_set_state_callback");
    a->st_set_read_cb = (void (*)(void *, void (*)(void *, size_t, void *), void *))dlsym(a->dl, "pa_stream_set_read_callback");
    a->st_set_write_cb = (void (*)(void *, void (*)(void *, size_t, void *), void *))dlsym(a->dl, "pa_stream_set_write_callback");
    a->st_set_attr_cb = (void (*)(void *, void (*)(void *, void *), void *))dlsym(a->dl, "pa_stream_set_buffer_attr_callback");
    a->st_connect_rec = (int (*)(void *, const char *, const N3k0PaBufAttr *, int))dlsym(a->dl, "pa_stream_connect_record");
    a->st_connect_play =
        (int (*)(void *, const char *, const N3k0PaBufAttr *, int, const void *, void *))dlsym(a->dl, "pa_stream_connect_playback");
    a->st_get_state = (int (*)(void *))dlsym(a->dl, "pa_stream_get_state");
    a->st_peek = (int (*)(void *, const void **, size_t *))dlsym(a->dl, "pa_stream_peek");
    a->st_drop = (int (*)(void *))dlsym(a->dl, "pa_stream_drop");
    a->st_readable = (size_t (*)(void *))dlsym(a->dl, "pa_stream_readable_size");
    a->st_write = (int (*)(void *, const void *, size_t, void (*)(void *), int64_t, int))dlsym(a->dl, "pa_stream_write");
    a->st_get_attr = (const N3k0PaBufAttr *(*)(void *))dlsym(a->dl, "pa_stream_get_buffer_attr");
    a->st_set_attr = (void *(*)(void *, const N3k0PaBufAttr *, void (*)(void *, int, void *), void *))
        dlsym(a->dl, "pa_stream_set_buffer_attr");
    a->st_disconnect = (int (*)(void *))dlsym(a->dl, "pa_stream_disconnect");
    a->st_unref = (void (*)(void *))dlsym(a->dl, "pa_stream_unref");
    a->op_cancel = (void (*)(void *))dlsym(a->dl, "pa_operation_cancel");
    a->op_unref = (void (*)(void *))dlsym(a->dl, "pa_operation_unref");
    if (!a->ml_new || !a->ml_start || !a->ml_stop || !a->ml_lock || !a->ml_unlock || !a->ml_wait || !a->ml_signal ||
        !a->ml_free || !a->ml_get_api || !a->ctx_new || !a->ctx_set_state_cb || !a->ctx_connect || !a->ctx_get_state ||
        !a->ctx_disconnect || !a->ctx_unref || !a->st_new || !a->st_set_state_cb || !a->st_set_read_cb ||
        !a->st_set_write_cb || !a->st_connect_rec || !a->st_connect_play || !a->st_get_state || !a->st_peek ||
        !a->st_drop || !a->st_readable || !a->st_write || !a->st_disconnect || !a->st_unref || !a->op_unref) {
        dlclose(a->dl);
        memset(a, 0, sizeof(*a));
        return -1;
    }
    return 0;
}

/* ------------------------------------------------------------------ */
/* Unified LinuxAudio Context                                          */
/* ------------------------------------------------------------------ */
enum { LA_NONE = 0, LA_PIPEWIRE = 1, LA_PULSE_ASYNC = 2 };

typedef struct LinuxAudio LinuxAudio;

typedef struct {
    LinuxAudio *la;
    void *stream;
    int kind; /* 0 = capture, 1 = playback, 2 = monitor */
    int state; /* atomic PW_STREAM_STATE_* */
    int ever_streamed; /* atomic 0/1 */
} PwStreamSlot;

struct LinuxAudio {
    int backend;
    int low_latency;
    int echo_cancel;
    int wake_fd;
    RtRing in_ring;
    RtRing out_ring;
    RtRing mon_ring;
    unsigned in_target;
    unsigned in_high;
    double out_target;
    double mon_target;
    double io_lat_ema;
    uint32_t live_quantum; /* atomic observed PipeWire playback quantum */
    uint32_t cap_quantum;  /* atomic observed PipeWire/PulseAudio capture quantum */

    /* Monitor state (stream open/close/recovery runs on dedicated non-RT control thread!) */
    int mon_enabled;        /* atomic 0/1 */
    uint32_t mon_gain_bits; /* atomic IEEE-754 float bits */
    float mon_gain_sm;      /* consumer-owned 5 ms smooth monitor gain ramp (click-free mute/gain) */
    int mon_faded_out;      /* atomic 0/1: set by RT callback once fade-out reaches 0 */
    int64_t mon_close_deadline_ms;
    char mon_dev[256];
    int mon_open;           /* atomic 0/1 */
    int mon_pushing;        /* atomic Dekker guard for mon_ring / pw_mon reset */
    int mon_open_fails;
    int64_t mon_retry_ms;
    int mon_ev_fd;
    pthread_t mon_th;
    int mon_th_started;
    int mon_th_stop;        /* atomic 0/1 */
    int pa_shrink_want;     /* atomic 0/1 */

    /* Disconnect / error tracking */
    int fatal_err; /* atomic 0=ok, 5=cap err, 6=out err */
    int64_t cap_paused_since_ms;
    int64_t out_paused_since_ms;
    int64_t mon_paused_since_ms;
    char err_msg[256];

    /* Native PipeWire handles */
    PwApi pw;
    void *pw_loop;
    PwStreamSlot pw_cap;
    PwStreamSlot pw_out;
    PwStreamSlot pw_mon;
    struct n3k0_pw_stream_events pw_ev_cap;
    struct n3k0_pw_stream_events pw_ev_out;
    struct n3k0_pw_stream_events pw_ev_mon;

    /* PulseAudio Async fallback handles */
    PaAsyncApi pa;
    void *pa_ml;
    void *pa_ctx;
    void *pa_cap;
    void *pa_out;
    void *pa_mon;
    uint32_t pa_want_tlength;
    int pa_tlength_inflated; /* atomic */
    int pa_shrink_pending;   /* atomic */
    int64_t pa_inflated_ms;  /* atomic */
    uint32_t pa_last_underruns;
    int64_t pa_clean_since_ms;
};

/* ---- Native PipeWire RT Callbacks (< 5 us, zero locks, zero allocs) ---- */
static void la_pw_on_state(void *data, int old_s, int new_s, const char *err) {
    (void)old_s;
    PwStreamSlot *sl = (PwStreamSlot *)data;
    if (!sl || !sl->la) return;
    __atomic_store_n(&sl->state, new_s, __ATOMIC_RELEASE);
    if (new_s == N3K0_PW_STATE_STREAMING) {
        __atomic_store_n(&sl->ever_streamed, 1, __ATOMIC_RELEASE);
        if (sl->kind == 2) la_wake_fd(sl->la->mon_ev_fd);
    } else if (sl->kind == 2) {
        la_wake_fd(sl->la->mon_ev_fd);
    } else if (new_s == N3K0_PW_STATE_ERROR) {
        if (err && err[0] && sl->la->err_msg[0] == '\0')
            snprintf(sl->la->err_msg, sizeof(sl->la->err_msg), "%s", err);
        __atomic_store_n(&sl->la->fatal_err, sl->kind == 0 ? 5 : 6, __ATOMIC_RELEASE);
        la_wake_fd(sl->la->wake_fd);
    }
}

static void la_pw_on_cap(void *data) {
    PwStreamSlot *sl = (PwStreamSlot *)data;
    if (!sl || !sl->stream || !sl->la) return;
    LinuxAudio *la = sl->la;
    struct n3k0_pw_buffer *b = la->pw.stream_dequeue(sl->stream);
    if (!b) return;
    if (b->buffer && b->buffer->n_datas > 0u) {
        struct n3k0_spa_data *sd = &b->buffer->datas[0];
        if (sd->data && sd->chunk && sd->chunk->size >= sizeof(float)) {
            uint32_t off = sd->chunk->offset;
            uint32_t sz = sd->chunk->size;
            if (off < sd->maxsize) {
                if (sz > sd->maxsize - off) sz = sd->maxsize - off;
                unsigned nframes = sz / (unsigned)sizeof(float);
                if (nframes > 0u) {
                    __atomic_store_n(&la->cap_quantum, nframes, __ATOMIC_RELAXED);
                    unsigned max_keep = nframes * 3u;
                    if (max_keep < 6144u) max_keep = 6144u;
                    if (max_keep >= RT_RING_CAP) max_keep = RT_RING_CAP - 1u;
                    const float *src = (const float *)((const uint8_t *)sd->data + off);
                    rt_ring_push(&la->in_ring, src, nframes, max_keep);
                    if (rt_ring_count(&la->in_ring) >= 256u) la_wake_fd(la->wake_fd);
                }
            }
        }
    }
    la->pw.stream_queue(sl->stream, b);
}

static void la_pw_on_out(void *data) {
    PwStreamSlot *sl = (PwStreamSlot *)data;
    if (!sl || !sl->stream || !sl->la) return;
    LinuxAudio *la = sl->la;
    struct n3k0_pw_buffer *b = la->pw.stream_dequeue(sl->stream);
    if (!b) return;
    if (b->buffer && b->buffer->n_datas > 0u) {
        struct n3k0_spa_data *sd = &b->buffer->datas[0];
        uint32_t max_f = sd->maxsize / 8u;
        uint64_t req = la->pw.has_requested ? b->requested : 0u;
        uint32_t nf = (req > 0u && req <= max_f) ? (uint32_t)req
                                                 : (max_f < 256u ? max_f : 256u);
        if (nf > 0u) __atomic_store_n(&la->live_quantum, nf, __ATOMIC_RELAXED);
        if (sd->data && nf > 0u) {
            float *dst = (float *)sd->data;
            uint32_t cq = __atomic_load_n(&la->cap_quantum, __ATOMIC_RELAXED);
            uint32_t qmax = nf > cq ? nf : cq;
            if (qmax > 4096u) qmax = 4096u;
            double tgt = la->out_target;
            double qmin = (double)qmax + (la->low_latency ? 128.0 : 256.0);
            if (qmin > tgt) tgt = qmin;
            rt_ring_pop_play_stereo(&la->out_ring, dst, nf, 1.0f, tgt, 512u, 1024u);
            if (sd->chunk) {
                sd->chunk->offset = 0u;
                sd->chunk->stride = 8;
                sd->chunk->size = nf * 8u;
            }
        }
    }
    la->pw.stream_queue(sl->stream, b);
}

static void la_pw_on_mon(void *data) {
    PwStreamSlot *sl = (PwStreamSlot *)data;
    if (!sl || !sl->stream || !sl->la) return;
    LinuxAudio *la = sl->la;
    struct n3k0_pw_buffer *b = la->pw.stream_dequeue(sl->stream);
    if (!b) return;
    if (b->buffer && b->buffer->n_datas > 0u) {
        struct n3k0_spa_data *sd = &b->buffer->datas[0];
        uint32_t max_f = sd->maxsize / 8u;
        uint64_t req = la->pw.has_requested ? b->requested : 0u;
        uint32_t nf = (req > 0u && req <= max_f) ? (uint32_t)req
                                                 : (max_f < 256u ? max_f : 256u);
        if (sd->data && nf > 0u) {
            float *dst = (float *)sd->data;
            int en = __atomic_load_n(&la->mon_enabled, __ATOMIC_ACQUIRE);
            if (en) __atomic_store_n(&la->mon_faded_out, 0, __ATOMIC_RELEASE);
            float gain = n3k0_load_f32_bits(&la->mon_gain_bits);
            if (!isfinite(gain) || gain < 0.0f) gain = 0.0f;
            if (gain > 4.0f) gain = 4.0f;
            float tgt_g = en ? gain : 0.0f;
            if (!en && la->mon_gain_sm <= 1e-4f) {
                la->mon_gain_sm = 0.0f;
                rt_ring_consumer_discard(&la->mon_ring, la->mon_target);
                memset(dst, 0, (size_t)nf * 8u);
                if (__atomic_exchange_n(&la->mon_faded_out, 1, __ATOMIC_ACQ_REL) == 0)
                    la_wake_fd(la->mon_ev_fd);
            } else {
                uint32_t cq = __atomic_load_n(&la->cap_quantum, __ATOMIC_RELAXED);
                uint32_t qmax = nf > cq ? nf : cq;
                if (qmax > 4096u) qmax = 4096u;
                double tgt = la->mon_target;
                if ((double)qmax + 256.0 > tgt) tgt = (double)qmax + 256.0;
                rt_ring_pop_play_stereo(&la->mon_ring, dst, nf, 1.0f, tgt, 512u, 1024u);
                const float alpha = 0.00416f; /* ~5 ms @ 48 kHz */
                float g = la->mon_gain_sm;
                for (uint32_t i = 0; i < nf; i++) {
                    g += alpha * (tgt_g - g);
                    dst[2u * i] *= g;
                    dst[2u * i + 1u] *= g;
                }
                if (!en && g <= 1e-4f) {
                    la->mon_gain_sm = 0.0f;
                    if (__atomic_exchange_n(&la->mon_faded_out, 1, __ATOMIC_ACQ_REL) == 0)
                        la_wake_fd(la->mon_ev_fd);
                } else {
                    la->mon_gain_sm = g;
                }
            }
            if (sd->chunk) {
                sd->chunk->offset = 0u;
                sd->chunk->stride = 8;
                sd->chunk->size = nf * 8u;
            }
        }
    }
    la->pw.stream_queue(sl->stream, b);
}

static void *la_pw_create_stream(LinuxAudio *la, PwStreamSlot *sl, const char *desc, const char *node_name,
                                 const char *cat, const char *target_dev, int dir, uint32_t channels,
                                 const struct n3k0_pw_stream_events *ev) {
    const char *lat_str = la->low_latency ? "128/48000" : "256/48000";
    void *props = la->pw.props_new("media.type", "Audio", "media.category", cat, "media.role", "Communication",
                                   "application.name", "N3K0 Voice Changer", "node.name", node_name,
                                   "node.description", desc, "node.latency", lat_str, NULL);
    if (!props) return NULL;
    {
        char pid_str[32];
        snprintf(pid_str, sizeof(pid_str), "%ld", (long)getpid());
        la->pw.props_set(props, "application.process.id", pid_str);
    }
    if (target_dev && target_dev[0] && strcmp(target_dev, "default") != 0) {
        la->pw.props_set(props, "target.object", target_dev);
        la->pw.props_set(props, "node.dont-reconnect", "true");
        la->pw.props_set(props, "node.dont-fallback", "true");
    }
    void *st = la->pw.stream_new_simple(la->pw.tloop_get_loop(la->pw_loop), desc, props, ev, sl);
    if (!st) return NULL;
    sl->stream = st;
    struct n3k0_spa_audio_fmt_pod pod;
    n3k0_build_pw_fmt_pod(&pod, 48000u, channels);
    const struct n3k0_spa_pod *pp = &pod.pod;
    int flags = N3K0_PW_FLAG_AUTOCONNECT | N3K0_PW_FLAG_MAP_BUFFERS | N3K0_PW_FLAG_RT_PROCESS;
    if (la->pw.stream_connect(st, dir, 0xFFFFFFFFu, flags, &pp, 1u) < 0) {
        la->pw.stream_destroy(st);
        sl->stream = NULL;
        return NULL;
    }
    return st;
}

static void la_sanitize_virtual_prefix(char *dst, size_t cap) {
    dst[0] = '\0';
    const char *vp = getenv("N3K0_VIRTUAL_PREFIX");
    if (!vp || !vp[0]) return;
    while (*vp == ' ' || *vp == '\t' || *vp == '\r' || *vp == '\n') vp++;
    size_t w = 0;
    for (const char *p = vp; *p && w + 1 < cap && w < 48; p++) {
        unsigned char c = (unsigned char)*p;
        if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '_' || c == '-') {
            if (w == 0 && c == '-') continue; /* align with Rust virtual_prefix().trim_start_matches('-') */
            dst[w++] = (char)c;
        }
    }
    dst[w] = '\0';
}

static void la_pw_node_name(char *dst, size_t cap, const char *suffix) {
    char vp[64];
    la_sanitize_virtual_prefix(vp, sizeof(vp));
    if (vp[0]) snprintf(dst, cap, "%s_%s", vp, suffix);
    else snprintf(dst, cap, "n3k0_%s", suffix);
}

/* Process-lifetime pinned libpipewire-0.3 handle + single pw_init(NULL, NULL).
 * PipeWire < 0.3.49 (e.g. Ubuntu 22.04 LTS) forbids re-init after pw_deinit(), and
 * mid-process dlclose tears down global SPA registries in a long-lived GUI process. */
static pthread_mutex_t g_pw_pin_lock = PTHREAD_MUTEX_INITIALIZER;
static PwApi g_pw_pinned;
static int g_pw_pinned_ok = 0;

static int la_acquire_pw_api(PwApi *out) {
    pthread_mutex_lock(&g_pw_pin_lock);
    if (!g_pw_pinned_ok) {
        if (n3k0_load_pw_api(&g_pw_pinned) != 0) {
            pthread_mutex_unlock(&g_pw_pin_lock);
            return -1;
        }
        g_pw_pinned.init(NULL, NULL);
        g_pw_pinned_ok = 1;
    }
    *out = g_pw_pinned;
    pthread_mutex_unlock(&g_pw_pin_lock);
    return 0;
}

static int la_open_pipewire(LinuxAudio *la, const char *in_dev, const char *out_dev) {
    if (la_acquire_pw_api(&la->pw) != 0) return -1;
    la->pw_loop = la->pw.tloop_new("n3k0-pw", NULL);
    if (!la->pw_loop) {
        return -1;
    }
    la->pw_cap = (PwStreamSlot){.la = la, .kind = 0};
    la->pw_out = (PwStreamSlot){.la = la, .kind = 1};
    la->pw_mon = (PwStreamSlot){.la = la, .kind = 2};
    memset(&la->pw_ev_cap, 0, sizeof(la->pw_ev_cap));
    memset(&la->pw_ev_out, 0, sizeof(la->pw_ev_out));
    memset(&la->pw_ev_mon, 0, sizeof(la->pw_ev_mon));
    la->pw_ev_cap.version = 2u;
    la->pw_ev_cap.state_changed = la_pw_on_state;
    la->pw_ev_cap.process = la_pw_on_cap;
    la->pw_ev_out.version = 2u;
    la->pw_ev_out.state_changed = la_pw_on_state;
    la->pw_ev_out.process = la_pw_on_out;
    la->pw_ev_mon.version = 2u;
    la->pw_ev_mon.state_changed = la_pw_on_state;
    la->pw_ev_mon.process = la_pw_on_mon;

    char cap_nn[96], out_nn[96];
    la_pw_node_name(cap_nn, sizeof(cap_nn), "mic_capture");
    la_pw_node_name(out_nn, sizeof(out_nn), "processed_voice");
    la->pw.tloop_lock(la->pw_loop);
    void *s_in = la_pw_create_stream(la, &la->pw_cap, "Mic Capture", cap_nn, "Capture", in_dev,
                                     N3K0_PW_DIR_INPUT, 1u, &la->pw_ev_cap);
    void *s_out = s_in ? la_pw_create_stream(la, &la->pw_out, "Processed Voice", out_nn, "Playback",
                                             out_dev, N3K0_PW_DIR_OUTPUT, 2u, &la->pw_ev_out)
                       : NULL;
    if (!s_in || !s_out || la->pw.tloop_start(la->pw_loop) < 0) {
        if (la->pw_out.stream) { la->pw.stream_destroy(la->pw_out.stream); la->pw_out.stream = NULL; }
        if (la->pw_cap.stream) { la->pw.stream_destroy(la->pw_cap.stream); la->pw_cap.stream = NULL; }
        la->pw.tloop_unlock(la->pw_loop);
        la->pw.tloop_destroy(la->pw_loop);
        la->pw_loop = NULL;
        return -1;
    }
    la->pw.tloop_unlock(la->pw_loop);

    /* Wait up to 2.5 s for both capture and playback to enter STREAMING */
    int64_t deadline = la_now_ms() + 2500LL;
    int64_t single_err_deadline = 0;
    while (la_now_ms() < deadline) {
        int cs = __atomic_load_n(&la->pw_cap.state, __ATOMIC_ACQUIRE);
        int os = __atomic_load_n(&la->pw_out.state, __ATOMIC_ACQUIRE);
        if (cs == N3K0_PW_STATE_STREAMING && os == N3K0_PW_STATE_STREAMING) {
            la->backend = LA_PIPEWIRE;
            return 0;
        }
        if (cs == N3K0_PW_STATE_ERROR && os == N3K0_PW_STATE_ERROR) {
            /* PipeWire daemon itself unreachable -> signal caller to fall back to PulseAudio async */
            break;
        }
        if (cs == N3K0_PW_STATE_ERROR || os == N3K0_PW_STATE_ERROR) {
            int other = (cs == N3K0_PW_STATE_ERROR) ? os : cs;
            if (other == N3K0_PW_STATE_STREAMING || other == N3K0_PW_STATE_PAUSED) break;
            /* Give the peer stream up to 200 ms to also report ERROR when PipeWire daemon is absent */
            int64_t now = la_now_ms();
            if (single_err_deadline == 0) single_err_deadline = now + 200LL;
            else if (now >= single_err_deadline) break;
        }
        usleep(10000);
    }

    int cs = __atomic_load_n(&la->pw_cap.state, __ATOMIC_ACQUIRE);
    int os = __atomic_load_n(&la->pw_out.state, __ATOMIC_ACQUIRE);
    int rc = -1;
    if (cs == N3K0_PW_STATE_STREAMING && os != N3K0_PW_STATE_STREAMING) {
        rc = 3; /* PipeWire works, virtual output missing */
    } else if (os == N3K0_PW_STATE_STREAMING && cs != N3K0_PW_STATE_STREAMING) {
        rc = 2; /* PipeWire works, mic missing */
    } else if (os == N3K0_PW_STATE_ERROR && cs == N3K0_PW_STATE_PAUSED) {
        rc = 3; /* PipeWire daemon reachable, virtual output missing */
    } else if (cs == N3K0_PW_STATE_ERROR && os == N3K0_PW_STATE_PAUSED) {
        rc = 2; /* PipeWire daemon reachable, mic missing */
    } else if (cs == N3K0_PW_STATE_PAUSED || os == N3K0_PW_STATE_PAUSED) {
        /* Connected to PipeWire daemon, target node not found */
        rc = (cs != N3K0_PW_STATE_STREAMING) ? 2 : 3;
    }

    la->pw.tloop_stop(la->pw_loop);
    if (la->pw_out.stream) { la->pw.stream_destroy(la->pw_out.stream); la->pw_out.stream = NULL; }
    if (la->pw_cap.stream) { la->pw.stream_destroy(la->pw_cap.stream); la->pw_cap.stream = NULL; }
    la->pw.tloop_destroy(la->pw_loop);
    la->pw_loop = NULL;
    return rc;
}

/* ---- PulseAudio Async Fallback Callbacks ---- */
static void la_pa_ctx_state_cb(void *ctx, void *ud) {
    LinuxAudio *la = (LinuxAudio *)ud;
    int st = la->pa.ctx_get_state(ctx);
    if (st == N3K0_PA_CTX_FAILED || st == N3K0_PA_CTX_TERMINATED) {
        __atomic_store_n(&la->fatal_err, 5, __ATOMIC_RELEASE);
        la_wake_fd(la->wake_fd);
    }
    la->pa.ml_signal(la->pa_ml, 0);
}

static void la_pa_st_state_cb(void *st, void *ud) {
    LinuxAudio *la = (LinuxAudio *)ud;
    int s = la->pa.st_get_state(st);
    if (s == N3K0_PA_ST_FAILED || s == N3K0_PA_ST_TERMINATED) {
        if (st == la->pa_cap || st == la->pa_out) {
            __atomic_store_n(&la->fatal_err, st == la->pa_cap ? 5 : 6, __ATOMIC_RELEASE);
            la_wake_fd(la->wake_fd);
        }
    }
    la->pa.ml_signal(la->pa_ml, 0);
}

static void la_pa_read_cb(void *st, size_t nbytes, void *ud) {
    (void)nbytes;
    LinuxAudio *la = (LinuxAudio *)ud;
    while (la->pa.st_readable(st) > 0u) {
        const void *ptr = NULL;
        size_t sz = 0u;
        if (la->pa.st_peek(st, &ptr, &sz) < 0) break;
        if (sz == 0u) break;
        if (ptr) {
            unsigned nf = (unsigned)(sz / sizeof(float));
            if (nf > 0u) {
                __atomic_store_n(&la->cap_quantum, nf, __ATOMIC_RELAXED);
                rt_ring_push(&la->in_ring, (const float *)ptr, nf, 6144u);
            }
        }
        la->pa.st_drop(st);
    }
    if (rt_ring_count(&la->in_ring) >= 256u) la_wake_fd(la->wake_fd);
}

static void la_pa_write_out_cb(void *st, size_t nbytes, void *ud) {
    LinuxAudio *la = (LinuxAudio *)ud;
    uint32_t nf = (uint32_t)(nbytes / 8u);
    if (nf == 0u) return;
    float stereo[4096];
    uint32_t done = 0u;
    while (done < nf) {
        uint32_t chunk = nf - done;
        if (chunk > 2048u) chunk = 2048u;
        rt_ring_pop_play_stereo(&la->out_ring, stereo, chunk, 1.0f, la->out_target, 512u, 1024u);
        if (la->pa.st_write(st, stereo, (size_t)chunk * 8u, NULL, 0, N3K0_PA_SEEK_REL) < 0) break;
        done += chunk;
    }
}

static void la_pa_write_mon_cb(void *st, size_t nbytes, void *ud) {
    LinuxAudio *la = (LinuxAudio *)ud;
    uint32_t nf = (uint32_t)(nbytes / 8u);
    if (nf == 0u) return;
    int en = __atomic_load_n(&la->mon_enabled, __ATOMIC_ACQUIRE);
    if (en) __atomic_store_n(&la->mon_faded_out, 0, __ATOMIC_RELEASE);
    float gain = n3k0_load_f32_bits(&la->mon_gain_bits);
    if (!isfinite(gain) || gain < 0.0f) gain = 0.0f;
    if (gain > 4.0f) gain = 4.0f;
    float tgt_g = en ? gain : 0.0f;
    float stereo[4096];
    uint32_t done = 0u;
    while (done < nf) {
        uint32_t chunk = nf - done;
        if (chunk > 2048u) chunk = 2048u;
        if (!en && la->mon_gain_sm <= 1e-4f) {
            la->mon_gain_sm = 0.0f;
            rt_ring_consumer_discard(&la->mon_ring, la->mon_target);
            memset(stereo, 0, (size_t)chunk * 8u);
            if (__atomic_exchange_n(&la->mon_faded_out, 1, __ATOMIC_ACQ_REL) == 0)
                la_wake_fd(la->mon_ev_fd);
        } else {
            rt_ring_pop_play_stereo(&la->mon_ring, stereo, chunk, 1.0f, la->mon_target, 512u, 1024u);
            const float alpha = 0.00416f; /* ~5 ms @ 48 kHz */
            float g = la->mon_gain_sm;
            for (uint32_t i = 0; i < chunk; i++) {
                g += alpha * (tgt_g - g);
                stereo[2u * i] *= g;
                stereo[2u * i + 1u] *= g;
            }
            if (!en && g <= 1e-4f) {
                la->mon_gain_sm = 0.0f;
                if (__atomic_exchange_n(&la->mon_faded_out, 1, __ATOMIC_ACQ_REL) == 0)
                    la_wake_fd(la->mon_ev_fd);
            } else {
                la->mon_gain_sm = g;
            }
        }
        if (la->pa.st_write(st, stereo, (size_t)chunk * 8u, NULL, 0, N3K0_PA_SEEK_REL) < 0) break;
        done += chunk;
    }
}

static void la_pa_shrink_cb(void *st, int success, void *ud) {
    LinuxAudio *la = (LinuxAudio *)ud;
    __atomic_store_n(&la->pa_shrink_pending, 0, __ATOMIC_RELEASE);
    if (!success || !la->pa.st_get_attr) return;
    const N3k0PaBufAttr *at = la->pa.st_get_attr(st);
    if (!at) return;
    uint32_t want = __atomic_load_n(&la->pa_want_tlength, __ATOMIC_ACQUIRE);
    /* Only adopt server's floor if our explicit shrink operation succeeded and server clamped it higher */
    if (at->tlength > want + want / 2u) {
        __atomic_store_n(&la->pa_want_tlength, at->tlength, __ATOMIC_RELEASE);
        __atomic_store_n(&la->pa_tlength_inflated, 0, __ATOMIC_RELEASE);
    }
}

static void la_pa_attr_cb(void *st, void *ud) {
    LinuxAudio *la = (LinuxAudio *)ud;
    if (!la->pa.st_get_attr) return;
    const N3k0PaBufAttr *at = la->pa.st_get_attr(st);
    if (!at) return;
    if (__atomic_load_n(&la->pa_shrink_pending, __ATOMIC_ACQUIRE)) return;
    uint32_t want = __atomic_load_n(&la->pa_want_tlength, __ATOMIC_ACQUIRE);
    if (at->tlength > want + want / 2u) {
        __atomic_store_n(&la->pa_inflated_ms, la_now_ms(), __ATOMIC_RELEASE);
        __atomic_store_n(&la->pa_tlength_inflated, 1, __ATOMIC_RELEASE);
    }
}

static int la_pa_wait_stream(LinuxAudio *la, void *st) {
    for (;;) {
        if (la->pa_ctx && la->pa.ctx_get_state) {
            int cs = la->pa.ctx_get_state(la->pa_ctx);
            if (cs == N3K0_PA_CTX_FAILED || cs == N3K0_PA_CTX_TERMINATED) return -1;
        }
        int s = la->pa.st_get_state(st);
        if (s == N3K0_PA_ST_READY) return 0;
        if (s == N3K0_PA_ST_FAILED || s == N3K0_PA_ST_TERMINATED) return -1;
        la->pa.ml_wait(la->pa_ml);
    }
}

static int la_open_pulse_async(LinuxAudio *la, const char *in_dev, const char *out_dev) {
    if (n3k0_load_pa_async_api(&la->pa) != 0) return 1;
    la->pa_ml = la->pa.ml_new();
    if (!la->pa_ml) goto fail;
    la->pa_ctx = la->pa.ctx_new(la->pa.ml_get_api(la->pa_ml), "N3K0 Voice Changer");
    if (!la->pa_ctx) goto fail;
    la->pa.ctx_set_state_cb(la->pa_ctx, la_pa_ctx_state_cb, la);
    la->pa.ml_lock(la->pa_ml);
    if (la->pa.ml_start(la->pa_ml) < 0 || la->pa.ctx_connect(la->pa_ctx, NULL, 0, NULL) < 0) {
        la->pa.ml_unlock(la->pa_ml);
        goto fail;
    }
    for (;;) {
        int cs = la->pa.ctx_get_state(la->pa_ctx);
        if (cs == N3K0_PA_CTX_READY) break;
        if (cs == N3K0_PA_CTX_FAILED || cs == N3K0_PA_CTX_TERMINATED) {
            la->pa.ml_unlock(la->pa_ml);
            goto fail;
        }
        la->pa.ml_wait(la->pa_ml);
    }

    N3k0PaSpec ss_in = {N3K0_PA_SAMPLE_F32LE, 48000u, 1};
    N3k0PaSpec ss_out = {N3K0_PA_SAMPLE_F32LE, 48000u, 2};
    uint32_t blk_in = 256u * (uint32_t)sizeof(float);
    uint32_t blk_out = 256u * 2u * (uint32_t)sizeof(float);
    N3k0PaBufAttr rec_attr = {blk_in * 4u, (uint32_t)-1, (uint32_t)-1, (uint32_t)-1, blk_in};
    la->pa_want_tlength = blk_out * 2u;
    N3k0PaBufAttr play_attr = {blk_out * 4u, la->pa_want_tlength, blk_out, blk_out, (uint32_t)-1};
    int rec_flags = N3K0_PA_FLAG_ADJ_LAT | N3K0_PA_FLAG_DONT_MOVE | N3K0_PA_FLAG_INTERP | N3K0_PA_FLAG_AUTO_TIME;
    int play_flags = rec_flags;

    const char *pa_in_dev = (in_dev && in_dev[0] && strcmp(in_dev, "default") != 0) ? in_dev : NULL;
    const char *pa_out_dev = (out_dev && out_dev[0] && strcmp(out_dev, "default") != 0) ? out_dev : NULL;
    la->pa_cap = la->pa.st_new(la->pa_ctx, "Mic Capture", &ss_in, NULL);
    if (!la->pa_cap) { la->pa.ml_unlock(la->pa_ml); goto fail_in; }
    la->pa.st_set_state_cb(la->pa_cap, la_pa_st_state_cb, la);
    la->pa.st_set_read_cb(la->pa_cap, la_pa_read_cb, la);
    if (la->pa.st_connect_rec(la->pa_cap, pa_in_dev, &rec_attr, rec_flags) < 0 || la_pa_wait_stream(la, la->pa_cap) != 0) {
        la->pa.ml_unlock(la->pa_ml);
        goto fail_in;
    }

    la->pa_out = la->pa.st_new(la->pa_ctx, "Processed Voice", &ss_out, NULL);
    if (!la->pa_out) { la->pa.ml_unlock(la->pa_ml); goto fail_out; }
    la->pa.st_set_state_cb(la->pa_out, la_pa_st_state_cb, la);
    la->pa.st_set_write_cb(la->pa_out, la_pa_write_out_cb, la);
    if (la->pa.st_set_attr_cb) la->pa.st_set_attr_cb(la->pa_out, la_pa_attr_cb, la);
    if (la->pa.st_connect_play(la->pa_out, pa_out_dev, &play_attr, play_flags, NULL, NULL) < 0 ||
        la_pa_wait_stream(la, la->pa_out) != 0) {
        la->pa.ml_unlock(la->pa_ml);
        goto fail_out;
    }
    if (la->pa.st_get_attr) {
        const N3k0PaBufAttr *init_at = la->pa.st_get_attr(la->pa_out);
        if (init_at && init_at->tlength > la->pa_want_tlength) {
            __atomic_store_n(&la->pa_want_tlength, init_at->tlength, __ATOMIC_RELEASE);
        }
    }
    la->pa.ml_unlock(la->pa_ml);
    la->pa_clean_since_ms = la_now_ms();
    la->backend = LA_PULSE_ASYNC;
    return 0;

fail_out:
    if (la->pa_ml) la->pa.ml_stop(la->pa_ml);
    if (la->pa.ctx_errno && la->pa.strerror_fn && la->pa_ctx)
        snprintf(la->err_msg, sizeof(la->err_msg), "%s", la->pa.strerror_fn(la->pa.ctx_errno(la->pa_ctx)));
    if (la->pa_out) { la->pa.st_disconnect(la->pa_out); la->pa.st_unref(la->pa_out); la->pa_out = NULL; }
    if (la->pa_cap) { la->pa.st_disconnect(la->pa_cap); la->pa.st_unref(la->pa_cap); la->pa_cap = NULL; }
    if (la->pa_ctx) { la->pa.ctx_disconnect(la->pa_ctx); la->pa.ctx_unref(la->pa_ctx); la->pa_ctx = NULL; }
    if (la->pa_ml) { la->pa.ml_free(la->pa_ml); la->pa_ml = NULL; }
    dlclose(la->pa.dl); la->pa.dl = NULL;
    return 3;

fail_in:
    if (la->pa_ml) la->pa.ml_stop(la->pa_ml);
    if (la->pa.ctx_errno && la->pa.strerror_fn && la->pa_ctx)
        snprintf(la->err_msg, sizeof(la->err_msg), "%s", la->pa.strerror_fn(la->pa.ctx_errno(la->pa_ctx)));
    if (la->pa_cap) { la->pa.st_disconnect(la->pa_cap); la->pa.st_unref(la->pa_cap); la->pa_cap = NULL; }
    if (la->pa_ctx) { la->pa.ctx_disconnect(la->pa_ctx); la->pa.ctx_unref(la->pa_ctx); la->pa_ctx = NULL; }
    if (la->pa_ml) { la->pa.ml_free(la->pa_ml); la->pa_ml = NULL; }
    dlclose(la->pa.dl); la->pa.dl = NULL;
    return 2;

fail:
    if (la->pa_ml) la->pa.ml_stop(la->pa_ml);
    if (la->pa_ctx) { la->pa.ctx_disconnect(la->pa_ctx); la->pa.ctx_unref(la->pa_ctx); la->pa_ctx = NULL; }
    if (la->pa_ml) { la->pa.ml_free(la->pa_ml); la->pa_ml = NULL; }
    if (la->pa.dl) { dlclose(la->pa.dl); la->pa.dl = NULL; }
    return 1;
}

/* ------------------------------------------------------------------ */
/* Public LinuxAudio Entry Points                                      */
/* ------------------------------------------------------------------ */
static void la_mon_ctrl_step(LinuxAudio *la);

static void *la_mon_ctrl_thread(void *arg) {
    (void)setpriority(PRIO_PROCESS, 0, 0);
    LinuxAudio *la = (LinuxAudio *)arg;
    while (!__atomic_load_n(&la->mon_th_stop, __ATOMIC_ACQUIRE)) {
        la_mon_ctrl_step(la);
        int want = __atomic_load_n(&la->mon_enabled, __ATOMIC_ACQUIRE);
        int open = __atomic_load_n(&la->mon_open, __ATOMIC_ACQUIRE);
        /* Sleep indefinitely in poll() when steady-state PipeWire; 10 ms poll while fading out; 500 ms retry/health poll */
        int tmo = -1;
        if (!want && open) tmo = 10;
        else if (want && !open) tmo = 500;
        else if (open && la->backend == LA_PULSE_ASYNC) tmo = 500;
        else if (open && la->backend == LA_PIPEWIRE) {
            if (__atomic_load_n(&la->pw_mon.state, __ATOMIC_ACQUIRE) != N3K0_PW_STATE_STREAMING)
                tmo = 500;
            else
                la->mon_paused_since_ms = 0;
        }
        struct pollfd pfd = {.fd = la->mon_ev_fd, .events = POLLIN};
        int pr = poll(&pfd, 1, tmo);
        if (pr > 0) la_drain_fd(la->mon_ev_fd);
    }
    return NULL;
}

static void la_start_mon_ctrl(LinuxAudio *la) {
    la->mon_ev_fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    if (la->mon_ev_fd < 0) return;
    __atomic_store_n(&la->mon_th_stop, 0, __ATOMIC_RELEASE);
    if (pthread_create(&la->mon_th, NULL, la_mon_ctrl_thread, la) == 0) {
        la->mon_th_started = 1;
    } else {
        close(la->mon_ev_fd);
        la->mon_ev_fd = -1;
    }
}

static int linux_audio_open(LinuxAudio *la, const char *in_dev, const char *out_dev, const char *mon_dev,
                            int low_latency, int echo_cancel) {
    memset(la, 0, sizeof(*la));
    la->wake_fd = -1;
    la->mon_ev_fd = -1;
    la->low_latency = low_latency;
    la->echo_cancel = echo_cancel;
    la->wake_fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    if (la->wake_fd < 0) return 1;
    if (mon_dev && mon_dev[0]) snprintf(la->mon_dev, sizeof(la->mon_dev), "%s", mon_dev);

    la->in_target = echo_cancel ? 480u : 256u;
    la->in_high = echo_cancel ? 1280u : (low_latency ? 768u : 1024u);
    la->out_target = echo_cancel ? 768.0 : (low_latency ? 256.0 : 512.0);
    la->mon_target = 512.0;
    la->io_lat_ema = (double)la->in_target + la->out_target;
    __atomic_store_n(&la->live_quantum, low_latency ? 128u : 256u, __ATOMIC_RELAXED);
    __atomic_store_n(&la->cap_quantum, low_latency ? 128u : 256u, __ATOMIC_RELAXED);

    rt_ring_init(&la->in_ring, (double)la->in_target);
    rt_ring_init(&la->out_ring, la->out_target);
    rt_ring_init(&la->mon_ring, la->mon_target);
    rt_ring_push_zeros(&la->out_ring, (unsigned)la->out_target, 6144u);

    const char *force_bk = getenv("N3K0_AUDIO_BACKEND");
    int try_pw = !(force_bk && strcmp(force_bk, "pulse") == 0);
    if (try_pw) {
        int pw_rc = la_open_pipewire(la, in_dev, out_dev);
        if (pw_rc == 0) {
            la_start_mon_ctrl(la);
            n3k0_logf(N3K0_LOG_INFO, "Linux audio backend: native PipeWire (RTKit SCHED_FIFO/RR)");
            return 0;
        }
        if (pw_rc == 2 || pw_rc == 3) {
            /* PipeWire daemon is alive, requested device missing -> do not mask error */
            n3k0_logf(N3K0_LOG_ERROR, "cannot open %s '%s'%s%s", pw_rc == 2 ? "microphone" : "virtual output",
                      pw_rc == 2 ? in_dev : out_dev, la->err_msg[0] ? ": " : "", la->err_msg);
            close(la->wake_fd);
            la->wake_fd = -1;
            return pw_rc;
        }
        /* PipeWire daemon unreachable: clear any startup error/ring state before PulseAudio async fallback */
        __atomic_store_n(&la->fatal_err, 0, __ATOMIC_RELEASE);
        la->err_msg[0] = '\0';
        la->cap_paused_since_ms = 0;
        la->out_paused_since_ms = 0;
        la_drain_fd(la->wake_fd);
        rt_ring_init(&la->in_ring, (double)la->in_target);
        rt_ring_init(&la->out_ring, la->out_target);
        rt_ring_push_zeros(&la->out_ring, (unsigned)la->out_target, 6144u);
    }

    int pa_rc = la_open_pulse_async(la, in_dev, out_dev);
    if (pa_rc == 0) {
        la_start_mon_ctrl(la);
        n3k0_logf(N3K0_LOG_INFO, "Linux audio backend: PulseAudio async (bounded self-healing ring)");
        return 0;
    }
    n3k0_logf(N3K0_LOG_ERROR, "cannot open %s '%s'%s%s", pa_rc == 2 ? "microphone" : (pa_rc == 3 ? "virtual output" : "audio"),
              pa_rc == 2 ? in_dev : out_dev, la->err_msg[0] ? ": " : "", la->err_msg);
    close(la->wake_fd);
    la->wake_fd = -1;
    return pa_rc;
}

static void linux_audio_wake(LinuxAudio *la) {
    if (la && la->wake_fd >= 0) la_wake_fd(la->wake_fd);
}

static int linux_audio_wait_block(LinuxAudio *la, float *in_dst, int is_silent, volatile sig_atomic_t *running) {
    while (__atomic_load_n(running, __ATOMIC_ACQUIRE)) {
        int ferr = __atomic_load_n(&la->fatal_err, __ATOMIC_ACQUIRE);
        if (ferr != 0) return -ferr;

        /* Detect PipeWire stream unlink/unplug if capture or virtual output leaves STREAMING for > 2.5 s */
        if (la->backend == LA_PIPEWIRE) {
            int64_t now = la_now_ms();
            int cs = __atomic_load_n(&la->pw_cap.state, __ATOMIC_ACQUIRE);
            if (cs != N3K0_PW_STATE_STREAMING && __atomic_load_n(&la->pw_cap.ever_streamed, __ATOMIC_ACQUIRE)) {
                if (la->cap_paused_since_ms == 0) la->cap_paused_since_ms = now;
                else if (now - la->cap_paused_since_ms > 2500LL) return -5;
            } else {
                la->cap_paused_since_ms = 0;
            }
            int os = __atomic_load_n(&la->pw_out.state, __ATOMIC_ACQUIRE);
            if (os != N3K0_PW_STATE_STREAMING && __atomic_load_n(&la->pw_out.ever_streamed, __ATOMIC_ACQUIRE)) {
                if (la->out_paused_since_ms == 0) la->out_paused_since_ms = now;
                else if (now - la->out_paused_since_ms > 2500LL) return -6;
            } else {
                la->out_paused_since_ms = 0;
            }
        }

        if (rt_ring_count(&la->in_ring) >= 256u) {
            uint32_t pq = __atomic_load_n(&la->live_quantum, __ATOMIC_RELAXED);
            uint32_t cq = __atomic_load_n(&la->cap_quantum, __ATOMIC_RELAXED);
            uint32_t q = cq > pq ? cq : pq;
            if (q > 4096u) q = 4096u;
            unsigned tgt = la->in_target;
            unsigned hi = la->in_high;
            if (q > tgt) {
                tgt = q;
                hi = q + 768u;
            }
            if (rt_ring_pop_cap(&la->in_ring, in_dst, 256u, tgt, hi, is_silent) == 256u) {
                double fill = (double)(rt_ring_count(&la->in_ring) + rt_ring_count(&la->out_ring));
                la->io_lat_ema += 0.04 * (fill - la->io_lat_ema);
                return 0;
            }
        }
        struct pollfd pfd = {.fd = la->wake_fd, .events = POLLIN};
        int pr = poll(&pfd, 1, 50);
        if (pr > 0) la_drain_fd(la->wake_fd);
    }
    return 1;
}

static void la_mon_wait_push_idle(LinuxAudio *la) {
    while (__atomic_load_n(&la->mon_pushing, __ATOMIC_SEQ_CST) != 0) {
        usleep(50);
    }
}

/* Runs exclusively on non-RT `la_mon_ctrl_thread` (never on RTKit DSP thread!). */
static void la_mon_ctrl_step(LinuxAudio *la) {
    int want = (__atomic_load_n(&la->mon_enabled, __ATOMIC_ACQUIRE) && la->mon_dev[0] != '\0');
    int open = __atomic_load_n(&la->mon_open, __ATOMIC_ACQUIRE);

    /* Handle PulseAudio tlength shrink off the RT thread */
    if (la->backend == LA_PULSE_ASYNC && la->pa.st_set_attr && la->pa_ml && la->pa_out &&
        __atomic_exchange_n(&la->pa_shrink_want, 0, __ATOMIC_ACQ_REL)) {
        uint32_t want_tl = __atomic_load_n(&la->pa_want_tlength, __ATOMIC_ACQUIRE);
        uint32_t blk_out = 256u * 2u * (uint32_t)sizeof(float);
        uint32_t maxl = want_tl * 2u;
        if (maxl < blk_out * 4u) maxl = blk_out * 4u;
        N3k0PaBufAttr attr = {maxl, want_tl, blk_out, blk_out, (uint32_t)-1};
        __atomic_store_n(&la->pa_shrink_pending, 1, __ATOMIC_RELEASE);
        la->pa.ml_lock(la->pa_ml);
        void *op = la->pa.st_set_attr(la->pa_out, &attr, la_pa_shrink_cb, la);
        if (op) la->pa.op_unref(op);
        else __atomic_store_n(&la->pa_shrink_pending, 0, __ATOMIC_RELEASE);
        __atomic_store_n(&la->pa_tlength_inflated, 0, __ATOMIC_RELEASE);
        la->pa.ml_unlock(la->pa_ml);
    }

    /* Tear down dead monitor streams (e.g. unplugged USB headset) so we can cleanly retry */
    if (open) {
        int dead = 0;
        if (la->backend == LA_PIPEWIRE) {
            int ms = __atomic_load_n(&la->pw_mon.state, __ATOMIC_ACQUIRE);
            if (ms == N3K0_PW_STATE_ERROR) {
                dead = 1;
            } else if (ms != N3K0_PW_STATE_STREAMING) {
                int64_t now = la_now_ms();
                if (la->mon_paused_since_ms == 0) la->mon_paused_since_ms = now;
                else if (now - la->mon_paused_since_ms > 2500LL) dead = 1;
            } else {
                la->mon_paused_since_ms = 0;
            }
        } else if (la->backend == LA_PULSE_ASYNC && la->pa_ml && la->pa_mon) {
            la->pa.ml_lock(la->pa_ml);
            int ps = la->pa.st_get_state(la->pa_mon);
            la->pa.ml_unlock(la->pa_ml);
            if (ps == N3K0_PA_ST_FAILED || ps == N3K0_PA_ST_TERMINATED) dead = 1;
        }
        if (dead) {
            __atomic_store_n(&la->mon_open, 0, __ATOMIC_SEQ_CST);
            la_mon_wait_push_idle(la);
            if (la->backend == LA_PIPEWIRE && la->pw_loop) {
                la->pw.tloop_lock(la->pw_loop);
                if (la->pw_mon.stream) {
                    la->pw.stream_destroy(la->pw_mon.stream);
                    la->pw_mon.stream = NULL;
                }
                la->pw.tloop_unlock(la->pw_loop);
            } else if (la->backend == LA_PULSE_ASYNC && la->pa_ml) {
                la->pa.ml_lock(la->pa_ml);
                if (la->pa_mon) {
                    la->pa.st_disconnect(la->pa_mon);
                    la->pa.st_unref(la->pa_mon);
                    la->pa_mon = NULL;
                }
                la->pa.ml_unlock(la->pa_ml);
            }
            open = 0;
            la->mon_paused_since_ms = 0;
            la->mon_retry_ms = la_now_ms() + 1000LL;
        }
    }
    if (!want) {
        la->mon_paused_since_ms = 0;
        if (open) {
            /* Keep monitor stream open briefly so the RT callback completes its 5 ms click-free fade-out */
            if (!__atomic_load_n(&la->mon_faded_out, __ATOMIC_ACQUIRE)) {
                int64_t now = la_now_ms();
                if (la->mon_close_deadline_ms == 0) la->mon_close_deadline_ms = now + 45LL;
                if (now < la->mon_close_deadline_ms) return;
            }
            la->mon_close_deadline_ms = 0;
            __atomic_store_n(&la->mon_open, 0, __ATOMIC_SEQ_CST);
            la_mon_wait_push_idle(la);
            if (la->backend == LA_PIPEWIRE && la->pw_loop) {
                la->pw.tloop_lock(la->pw_loop);
                if (la->pw_mon.stream) {
                    la->pw.stream_destroy(la->pw_mon.stream);
                    la->pw_mon.stream = NULL;
                }
                la->pw.tloop_unlock(la->pw_loop);
            } else if (la->backend == LA_PULSE_ASYNC && la->pa_ml) {
                la->pa.ml_lock(la->pa_ml);
                if (la->pa_mon) {
                    la->pa.st_disconnect(la->pa_mon);
                    la->pa.st_unref(la->pa_mon);
                    la->pa_mon = NULL;
                }
                la->pa.ml_unlock(la->pa_ml);
            }
            la->mon_gain_sm = 0.0f;
            __atomic_store_n(&la->mon_faded_out, 1, __ATOMIC_RELEASE);
        } else {
            la->mon_close_deadline_ms = 0;
        }
        return;
    }

    la->mon_close_deadline_ms = 0;
    if (!open) {
        int64_t now = la_now_ms();
        if (now < la->mon_retry_ms) return;
        la_mon_wait_push_idle(la);
        la->mon_gain_sm = 0.0f;
        __atomic_store_n(&la->mon_faded_out, 0, __ATOMIC_RELEASE);
        rt_ring_reset(&la->mon_ring, la->mon_target);
        rt_ring_push_zeros(&la->mon_ring, (unsigned)la->mon_target, 6144u);
        int ok = 0;
        if (la->backend == LA_PIPEWIRE && la->pw_loop) {
            char mon_nn[96];
            la_pw_node_name(mon_nn, sizeof(mon_nn), "voice_monitor");
            la->pw.tloop_lock(la->pw_loop);
            la->pw_mon.la = la;
            la->pw_mon.stream = NULL;
            la->pw_mon.kind = 2;
            __atomic_store_n(&la->pw_mon.state, N3K0_PW_STATE_UNCONNECTED, __ATOMIC_RELEASE);
            __atomic_store_n(&la->pw_mon.ever_streamed, 0, __ATOMIC_RELEASE);
            void *ms = la_pw_create_stream(la, &la->pw_mon, "Voice Monitor", mon_nn, "Playback",
                                           la->mon_dev, N3K0_PW_DIR_OUTPUT, 2u, &la->pw_ev_mon);
            la->pw.tloop_unlock(la->pw_loop);
            ok = (ms != NULL);
        } else if (la->backend == LA_PULSE_ASYNC && la->pa_ml) {
            N3k0PaSpec ss = {N3K0_PA_SAMPLE_F32LE, 48000u, 2};
            uint32_t blk = 256u * 2u * (uint32_t)sizeof(float);
            N3k0PaBufAttr attr = {blk * 4u, blk * 2u, blk, blk, (uint32_t)-1};
            int flags = N3K0_PA_FLAG_ADJ_LAT | N3K0_PA_FLAG_DONT_MOVE;
            la->pa.ml_lock(la->pa_ml);
            void *ms = la->pa.st_new(la->pa_ctx, "Voice Monitor", &ss, NULL);
            if (ms) {
                la->pa.st_set_state_cb(ms, la_pa_st_state_cb, la);
                la->pa.st_set_write_cb(ms, la_pa_write_mon_cb, la);
                const char *mdev = strcmp(la->mon_dev, "default") != 0 ? la->mon_dev : NULL;
                if (la->pa.st_connect_play(ms, mdev, &attr, flags, NULL, NULL) == 0) {
                    la->pa_mon = ms;
                    ok = 1;
                } else {
                    la->pa.st_unref(ms);
                }
            }
            la->pa.ml_unlock(la->pa_ml);
        }
        if (ok) {
            la->mon_paused_since_ms = 0;
            __atomic_store_n(&la->mon_open, 1, __ATOMIC_RELEASE);
            la->mon_open_fails = 0;
        } else {
            if (++la->mon_open_fails == 1) {
                n3k0_logf(N3K0_LOG_WARN, "monitor device unavailable: %s", la->mon_dev);
            }
            la->mon_retry_ms = now + 500LL;
        }
    }
}

/* 100% wait-free RT output push (zero PipeWire/Pulse locks, zero stream open/close!) */
static void linux_audio_push_out(LinuxAudio *la, const float *out_src, int mon_on, float mon_gain) {
    uint32_t pq = __atomic_load_n(&la->live_quantum, __ATOMIC_RELAXED);
    uint32_t cq = __atomic_load_n(&la->cap_quantum, __ATOMIC_RELAXED);
    uint32_t qmax = pq > cq ? pq : cq;
    unsigned max_keep = qmax * 3u;
    if (max_keep < 6144u) max_keep = 6144u;
    if (max_keep >= RT_RING_CAP) max_keep = RT_RING_CAP - 1u;
    rt_ring_push(&la->out_ring, out_src, 256u, max_keep);

    int want = (mon_on && la->mon_dev[0] != '\0') ? 1 : 0;
    __atomic_store_n(&la->mon_enabled, want, __ATOMIC_RELEASE);
    n3k0_store_f32_bits(&la->mon_gain_bits, mon_gain);

    int open = __atomic_load_n(&la->mon_open, __ATOMIC_ACQUIRE);
    int mon_err = 0;
    if (open) {
        __atomic_fetch_add(&la->mon_pushing, 1, __ATOMIC_SEQ_CST);
        if (__atomic_load_n(&la->mon_open, __ATOMIC_SEQ_CST)) {
            int pw_st = (la->backend == LA_PIPEWIRE)
                            ? __atomic_load_n(&la->pw_mon.state, __ATOMIC_ACQUIRE)
                            : N3K0_PW_STATE_STREAMING;
            if (la->backend == LA_PIPEWIRE && pw_st == N3K0_PW_STATE_ERROR) mon_err = 1;
            int keep_feed = want || !__atomic_load_n(&la->mon_faded_out, __ATOMIC_ACQUIRE);
            if (keep_feed && pw_st == N3K0_PW_STATE_STREAMING) {
                rt_ring_push(&la->mon_ring, out_src, 256u, max_keep);
            }
        }
        __atomic_fetch_sub(&la->mon_pushing, 1, __ATOMIC_RELEASE);
    }
    if (want != open || mon_err) {
        la_wake_fd(la->mon_ev_fd);
    }

    /* PulseAudio fallback: delegate tlength shrink off RT thread after 2 s of clean playback */
    if (la->backend == LA_PULSE_ASYNC && la->pa.st_set_attr &&
        __atomic_load_n(&la->pa_tlength_inflated, __ATOMIC_ACQUIRE) &&
        !__atomic_load_n(&la->pa_shrink_pending, __ATOMIC_ACQUIRE)) {
        uint32_t u = __atomic_load_n(&la->out_ring.underruns, __ATOMIC_RELAXED);
        int64_t now = la_now_ms();
        int64_t inf_ms = __atomic_load_n(&la->pa_inflated_ms, __ATOMIC_ACQUIRE);
        if (inf_ms > la->pa_clean_since_ms) la->pa_clean_since_ms = inf_ms;
        if (u != la->pa_last_underruns) {
            la->pa_last_underruns = u;
            la->pa_clean_since_ms = now;
        } else if (now - la->pa_clean_since_ms >= 2000LL) {
            __atomic_store_n(&la->pa_shrink_want, 1, __ATOMIC_RELEASE);
            la_wake_fd(la->mon_ev_fd);
            la->pa_clean_since_ms = now;
        }
    }
}

static double linux_audio_io_lat_samples(const LinuxAudio *la) {
    if (!la) return 512.0;
    return la->io_lat_ema;
}

static uint32_t linux_audio_xruns(const LinuxAudio *la) {
    if (!la) return 0u;
    return __atomic_load_n(&la->in_ring.recoveries, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->in_ring.producer_drops, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->out_ring.recoveries, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->out_ring.producer_drops, __ATOMIC_RELAXED) +
           __atomic_load_n(&la->out_ring.underruns, __ATOMIC_RELAXED);
}

static void linux_audio_close(LinuxAudio *la) {
    if (!la) return;
    if (la->mon_th_started) {
        __atomic_store_n(&la->mon_th_stop, 1, __ATOMIC_RELEASE);
        la_wake_fd(la->mon_ev_fd);
        pthread_join(la->mon_th, NULL);
        la->mon_th_started = 0;
    }
    __atomic_store_n(&la->mon_open, 0, __ATOMIC_RELEASE);
    if (la->backend == LA_PIPEWIRE && la->pw_loop) {
        la->pw.tloop_stop(la->pw_loop);
        if (la->pw_mon.stream) { la->pw.stream_destroy(la->pw_mon.stream); la->pw_mon.stream = NULL; }
        if (la->pw_out.stream) { la->pw.stream_destroy(la->pw_out.stream); la->pw_out.stream = NULL; }
        if (la->pw_cap.stream) { la->pw.stream_destroy(la->pw_cap.stream); la->pw_cap.stream = NULL; }
        la->pw.tloop_destroy(la->pw_loop);
        la->pw_loop = NULL;
    } else if (la->backend == LA_PULSE_ASYNC && la->pa_ml) {
        la->pa.ml_stop(la->pa_ml);
        if (la->pa_mon) { la->pa.st_disconnect(la->pa_mon); la->pa.st_unref(la->pa_mon); la->pa_mon = NULL; }
        if (la->pa_out) { la->pa.st_disconnect(la->pa_out); la->pa.st_unref(la->pa_out); la->pa_out = NULL; }
        if (la->pa_cap) { la->pa.st_disconnect(la->pa_cap); la->pa.st_unref(la->pa_cap); la->pa_cap = NULL; }
        if (la->pa_ctx) { la->pa.ctx_disconnect(la->pa_ctx); la->pa.ctx_unref(la->pa_ctx); la->pa_ctx = NULL; }
        la->pa.ml_free(la->pa_ml);
        la->pa_ml = NULL;
        if (la->pa.dl) { dlclose(la->pa.dl); la->pa.dl = NULL; }
    }
    if (la->mon_ev_fd >= 0) {
        close(la->mon_ev_fd);
        la->mon_ev_fd = -1;
    }
    if (la->wake_fd >= 0) {
        close(la->wake_fd);
        la->wake_fd = -1;
    }
    la->backend = LA_NONE;
}

/* Persistent native libpulse control & graph introspection + sample player */
/* ------------------------------------------------------------------ */
/* Native Linux Device Enumeration via libpulse.so.0 (Zero Fork!)     */
/* Emits JSON: {"sources":[[n,d],...],"sinks":[[n,d],...],            */
/*              "default_source":"...","default_sink":"..."}          */
/* ------------------------------------------------------------------ */
static int la_json_append_str(char *buf, size_t cap, size_t *pos, const char *s) {
    size_t n = strlen(s);
    if (*pos + n >= cap) return -1;
    memcpy(buf + *pos, s, n);
    *pos += n;
    buf[*pos] = '\0';
    return 0;
}

static int la_json_append_esc(char *buf, size_t cap, size_t *pos, const char *s) {
    if (la_json_append_str(buf, cap, pos, "\"") != 0) return -1;
    if (s) {
        for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
            char esc[8];
            if (*p == '"' || *p == '\\') {
                esc[0] = '\\';
                esc[1] = (char)*p;
                esc[2] = '\0';
                if (la_json_append_str(buf, cap, pos, esc) != 0) return -1;
            } else if (*p < 0x20) {
                snprintf(esc, sizeof(esc), "\\u%04x", (unsigned)*p);
                if (la_json_append_str(buf, cap, pos, esc) != 0) return -1;
            } else {
                esc[0] = (char)*p;
                esc[1] = '\0';
                if (la_json_append_str(buf, cap, pos, esc) != 0) return -1;
            }
        }
    }
    return la_json_append_str(buf, cap, pos, "\"");
}

/* Frozen ABI structs since PulseAudio 0.9.11 (verified against libpulse 17.0) */
struct n3k0_pa_dev_head {
    const char *name;
    uint32_t index;
    const char *description;
};

struct n3k0_pa_server_info {
    const char *user_name;
    const char *host_name;
    const char *server_version;
    const char *server_name;
    N3k0PaSpec sample_spec;
    const char *default_sink_name;
    const char *default_source_name;
};

typedef struct {
    uint8_t channels;
    int map[32];
} N3k0PaChannelMap;

typedef struct {
    uint8_t channels;
    uint32_t values[32];
} N3k0PaCVolume;

struct n3k0_pa_sink_input_info {
    uint32_t index;
    const char *name;
    uint32_t owner_module;
    uint32_t client;
    uint32_t sink;
    N3k0PaSpec sample_spec;
    N3k0PaChannelMap channel_map;
    N3k0PaCVolume volume;
    uint64_t buffer_usec;
    uint64_t sink_usec;
    const char *resample_method;
    const char *driver;
    int mute;
    const void *proplist;
};

struct n3k0_pa_source_output_info {
    uint32_t index;
    const char *name;
    uint32_t owner_module;
    uint32_t client;
    uint32_t source;
    N3k0PaSpec sample_spec;
    N3k0PaChannelMap channel_map;
    uint64_t buffer_usec;
    uint64_t source_usec;
    const char *resample_method;
    const char *driver;
    const void *proplist;
};

enum {
    N3K0_PA_SUB_SINK = 0x0001u,
    N3K0_PA_SUB_SOURCE = 0x0002u,
    N3K0_PA_SUB_SINK_INPUT = 0x0004u,
    N3K0_PA_SUB_SOURCE_OUTPUT = 0x0008u,
    N3K0_PA_SUB_SERVER = 0x0080u,
};

typedef struct {
    void *ml;
    void (*ml_signal)(void *, int);
    const char *(*proplist_gets)(const void *, const char *);
    char *buf;
    size_t cap;
    size_t pos;
    int count;
    int err;
    int done;
    int ok_val;
    int include_index;
    char def_sink[256];
    char def_src[256];
} LaListCtx;

typedef struct {
    pthread_mutex_t lock;
    int loaded;
    int connected;
    PaAsyncApi pa;
    void *ml;
    void *ctx;
    void *(*get_sources)(void *, void (*)(void *, const struct n3k0_pa_dev_head *, int, void *), void *);
    void *(*get_sinks)(void *, void (*)(void *, const struct n3k0_pa_dev_head *, int, void *), void *);
    void *(*get_srv)(void *, void (*)(void *, const struct n3k0_pa_server_info *, void *), void *);
    void *(*get_sink_inputs)(void *, void (*)(void *, const struct n3k0_pa_sink_input_info *, int, void *), void *);
    void *(*get_source_outputs)(void *, void (*)(void *, const struct n3k0_pa_source_output_info *, int, void *), void *);
    void *(*set_def_source)(void *, const char *, void (*)(void *, int, void *), void *);
    void *(*move_sink_input)(void *, uint32_t, const char *, void (*)(void *, int, void *), void *);
    void *(*move_source_output)(void *, uint32_t, const char *, void (*)(void *, int, void *), void *);
    void (*set_sub_cb)(void *, void (*)(void *, int, uint32_t, void *), void *);
    void *(*subscribe)(void *, unsigned, void (*)(void *, int, void *), void *);
    const char *(*proplist_gets)(const void *, const char *);
    uint64_t event_seq; /* atomic monotonic counter bumped by pa_context_subscribe */
} LaPulseCtl;

static LaPulseCtl g_pa_ctl = {.lock = PTHREAD_MUTEX_INITIALIZER};

static void la_pa_ctl_state_cb(void *ctx, void *ud) {
    LaPulseCtl *ctl = (LaPulseCtl *)ud;
    if (!ctl) return;
    if (ctx && ctl->pa.ctx_get_state) {
        int cs = ctl->pa.ctx_get_state(ctx);
        if (cs == N3K0_PA_CTX_FAILED || cs == N3K0_PA_CTX_TERMINATED) {
            /* Reset event_seq to 0 so graph monitors trigger a snapshot & auto-reconnect */
            __atomic_store_n(&ctl->event_seq, 0u, __ATOMIC_RELEASE);
        }
    }
    if (ctl->ml && ctl->pa.ml_signal) ctl->pa.ml_signal(ctl->ml, 0);
}

static void la_pa_ctl_sub_cb(void *ctx, int t, uint32_t idx, void *ud) {
    (void)ctx; (void)t; (void)idx;
    LaPulseCtl *ctl = (LaPulseCtl *)ud;
    if (ctl) __atomic_add_fetch(&ctl->event_seq, 1u, __ATOMIC_RELEASE);
}

/* Must be called with g_pa_ctl.lock held. Keeps one persistent lazy libpulse connection
 * pinned for process lifetime (zero repeated dlopen/connect handshakes; auto-reconnects if daemon restarts). */
static int la_pa_ctl_ensure_locked(void) {
    if (!g_pa_ctl.loaded) {
        if (n3k0_load_pa_async_api(&g_pa_ctl.pa) != 0) return -1;
        void *dl = g_pa_ctl.pa.dl;
        g_pa_ctl.get_sources = (void *(*)(void *, void (*)(void *, const struct n3k0_pa_dev_head *, int, void *), void *))
            dlsym(dl, "pa_context_get_source_info_list");
        g_pa_ctl.get_sinks = (void *(*)(void *, void (*)(void *, const struct n3k0_pa_dev_head *, int, void *), void *))
            dlsym(dl, "pa_context_get_sink_info_list");
        g_pa_ctl.get_srv = (void *(*)(void *, void (*)(void *, const struct n3k0_pa_server_info *, void *), void *))
            dlsym(dl, "pa_context_get_server_info");
        g_pa_ctl.get_sink_inputs =
            (void *(*)(void *, void (*)(void *, const struct n3k0_pa_sink_input_info *, int, void *), void *))
            dlsym(dl, "pa_context_get_sink_input_info_list");
        g_pa_ctl.get_source_outputs =
            (void *(*)(void *, void (*)(void *, const struct n3k0_pa_source_output_info *, int, void *), void *))
            dlsym(dl, "pa_context_get_source_output_info_list");
        g_pa_ctl.set_def_source =
            (void *(*)(void *, const char *, void (*)(void *, int, void *), void *))
            dlsym(dl, "pa_context_set_default_source");
        g_pa_ctl.move_sink_input =
            (void *(*)(void *, uint32_t, const char *, void (*)(void *, int, void *), void *))
            dlsym(dl, "pa_context_move_sink_input_by_name");
        g_pa_ctl.move_source_output =
            (void *(*)(void *, uint32_t, const char *, void (*)(void *, int, void *), void *))
            dlsym(dl, "pa_context_move_source_output_by_name");
        g_pa_ctl.set_sub_cb =
            (void (*)(void *, void (*)(void *, int, uint32_t, void *), void *))
            dlsym(dl, "pa_context_set_subscribe_callback");
        g_pa_ctl.subscribe =
            (void *(*)(void *, unsigned, void (*)(void *, int, void *), void *))
            dlsym(dl, "pa_context_subscribe");
        g_pa_ctl.proplist_gets =
            (const char *(*)(const void *, const char *))dlsym(dl, "pa_proplist_gets");
        if (!g_pa_ctl.get_sources || !g_pa_ctl.get_sinks || !g_pa_ctl.get_srv) {
            dlclose(dl);
            memset(&g_pa_ctl.pa, 0, sizeof(g_pa_ctl.pa));
            g_pa_ctl.get_sources = NULL;
            g_pa_ctl.get_sinks = NULL;
            g_pa_ctl.get_srv = NULL;
            return -1;
        }
        g_pa_ctl.loaded = 1;
    }

    if (g_pa_ctl.connected && g_pa_ctl.ml && g_pa_ctl.ctx) {
        g_pa_ctl.pa.ml_lock(g_pa_ctl.ml);
        int cs = g_pa_ctl.pa.ctx_get_state(g_pa_ctl.ctx);
        if (cs == N3K0_PA_CTX_READY) {
            g_pa_ctl.pa.ml_unlock(g_pa_ctl.ml);
            return 0;
        }
        /* Clear callbacks under mainloop lock before stopping/disconnecting */
        g_pa_ctl.pa.ctx_set_state_cb(g_pa_ctl.ctx, NULL, NULL);
        if (g_pa_ctl.set_sub_cb) g_pa_ctl.set_sub_cb(g_pa_ctl.ctx, NULL, NULL);
        g_pa_ctl.pa.ml_unlock(g_pa_ctl.ml);
        /* Server restarted or dropped connection -> tear down stale handle and reconnect */
        g_pa_ctl.pa.ml_stop(g_pa_ctl.ml);
        g_pa_ctl.pa.ctx_disconnect(g_pa_ctl.ctx);
        g_pa_ctl.pa.ctx_unref(g_pa_ctl.ctx);
        g_pa_ctl.pa.ml_free(g_pa_ctl.ml);
        g_pa_ctl.ctx = NULL;
        g_pa_ctl.ml = NULL;
        g_pa_ctl.connected = 0;
    }

    void *ml = g_pa_ctl.pa.ml_new();
    if (!ml) return -1;
    void *ctx = g_pa_ctl.pa.ctx_new(g_pa_ctl.pa.ml_get_api(ml), "N3K0 Audio Control");
    if (!ctx) { g_pa_ctl.pa.ml_free(ml); return -1; }
    g_pa_ctl.ml = ml;
    g_pa_ctl.ctx = ctx;
    g_pa_ctl.pa.ctx_set_state_cb(ctx, la_pa_ctl_state_cb, &g_pa_ctl);
    if (g_pa_ctl.set_sub_cb) g_pa_ctl.set_sub_cb(ctx, la_pa_ctl_sub_cb, &g_pa_ctl);

    g_pa_ctl.pa.ml_lock(ml);
    int ready = 0;
    int ml_started = (g_pa_ctl.pa.ml_start(ml) == 0);
    if (ml_started && g_pa_ctl.pa.ctx_connect(ctx, NULL, 0, NULL) == 0) {
        for (;;) {
            int cs = g_pa_ctl.pa.ctx_get_state(ctx);
            if (cs == N3K0_PA_CTX_READY) { ready = 1; break; }
            if (cs == N3K0_PA_CTX_FAILED || cs == N3K0_PA_CTX_TERMINATED) break;
            g_pa_ctl.pa.ml_wait(ml);
        }
        if (ready && g_pa_ctl.subscribe) {
            unsigned mask = N3K0_PA_SUB_SINK | N3K0_PA_SUB_SOURCE |
                            N3K0_PA_SUB_SINK_INPUT | N3K0_PA_SUB_SOURCE_OUTPUT | N3K0_PA_SUB_SERVER;
            void *sop = g_pa_ctl.subscribe(ctx, mask, NULL, NULL);
            if (sop) g_pa_ctl.pa.op_unref(sop);
            __atomic_add_fetch(&g_pa_ctl.event_seq, 1u, __ATOMIC_RELEASE);
        }
    }
    if (!ready) {
        g_pa_ctl.pa.ctx_set_state_cb(ctx, NULL, NULL);
        if (g_pa_ctl.set_sub_cb) g_pa_ctl.set_sub_cb(ctx, NULL, NULL);
    }
    g_pa_ctl.pa.ml_unlock(ml);

    if (!ready) {
        if (ml_started) g_pa_ctl.pa.ml_stop(ml);
        g_pa_ctl.pa.ctx_disconnect(ctx);
        g_pa_ctl.pa.ctx_unref(ctx);
        g_pa_ctl.pa.ml_free(ml);
        g_pa_ctl.ctx = NULL;
        g_pa_ctl.ml = NULL;
        return -1;
    }
    g_pa_ctl.connected = 1;
    return 0;
}

static void la_list_dev_cb(void *ctx, const struct n3k0_pa_dev_head *info, int eol, void *ud) {
    (void)ctx;
    LaListCtx *c = (LaListCtx *)ud;
    if (!c) return;
    if (eol != 0) {
        if (eol < 0) c->err = 1;
        c->done = 1;
        c->ml_signal(c->ml, 0);
        return;
    }
    if (!info || !info->name || c->err) return;
    const char *desc = (info->description && info->description[0]) ? info->description : info->name;
    if (c->count > 0 && la_json_append_str(c->buf, c->cap, &c->pos, ",") != 0) { c->err = 1; return; }
    if (c->include_index) {
        char idbuf[48];
        snprintf(idbuf, sizeof(idbuf), "{\"index\":%u,\"name\":", info->index);
        if (la_json_append_str(c->buf, c->cap, &c->pos, idbuf) != 0 ||
            la_json_append_esc(c->buf, c->cap, &c->pos, info->name) != 0 ||
            la_json_append_str(c->buf, c->cap, &c->pos, ",\"description\":") != 0 ||
            la_json_append_esc(c->buf, c->cap, &c->pos, desc) != 0 ||
            la_json_append_str(c->buf, c->cap, &c->pos, "}") != 0) {
            c->err = 1;
            return;
        }
    } else {
        if (la_json_append_str(c->buf, c->cap, &c->pos, "[") != 0 ||
            la_json_append_esc(c->buf, c->cap, &c->pos, info->name) != 0 ||
            la_json_append_str(c->buf, c->cap, &c->pos, ",") != 0 ||
            la_json_append_esc(c->buf, c->cap, &c->pos, desc) != 0 ||
            la_json_append_str(c->buf, c->cap, &c->pos, "]") != 0) {
            c->err = 1;
            return;
        }
    }
    c->count++;
}

static int la_append_proplist_json(LaListCtx *c, const void *proplist) {
    static const char *const keys[6] = {
        "application.name",
        "node.name",
        "application.process.id",
        "application.process.binary",
        "media.name",
        "node.dont-reconnect",
    };
    if (la_json_append_str(c->buf, c->cap, &c->pos, "\"properties\":{") != 0) return -1;
    int first = 1;
    if (proplist && c->proplist_gets) {
        for (int i = 0; i < 6; i++) {
            const char *val = c->proplist_gets(proplist, keys[i]);
            if (!val || !val[0]) continue;
            if (!first && la_json_append_str(c->buf, c->cap, &c->pos, ",") != 0) return -1;
            if (la_json_append_esc(c->buf, c->cap, &c->pos, keys[i]) != 0 ||
                la_json_append_str(c->buf, c->cap, &c->pos, ":") != 0 ||
                la_json_append_esc(c->buf, c->cap, &c->pos, val) != 0) return -1;
            first = 0;
        }
    }
    return la_json_append_str(c->buf, c->cap, &c->pos, "}");
}

static void la_list_sink_input_cb(void *ctx, const struct n3k0_pa_sink_input_info *info, int eol, void *ud) {
    (void)ctx;
    LaListCtx *c = (LaListCtx *)ud;
    if (!c) return;
    if (eol != 0) {
        if (eol < 0) c->err = 1;
        c->done = 1;
        c->ml_signal(c->ml, 0);
        return;
    }
    if (!info || c->err) return;
    if (c->count > 0 && la_json_append_str(c->buf, c->cap, &c->pos, ",") != 0) { c->err = 1; return; }
    char head[64];
    snprintf(head, sizeof(head), "{\"index\":%u,\"sink\":%u,", info->index, info->sink);
    if (la_json_append_str(c->buf, c->cap, &c->pos, head) != 0 ||
        la_append_proplist_json(c, info->proplist) != 0 ||
        la_json_append_str(c->buf, c->cap, &c->pos, "}") != 0) {
        c->err = 1;
        return;
    }
    c->count++;
}

static void la_list_source_output_cb(void *ctx, const struct n3k0_pa_source_output_info *info, int eol, void *ud) {
    (void)ctx;
    LaListCtx *c = (LaListCtx *)ud;
    if (!c) return;
    if (eol != 0) {
        if (eol < 0) c->err = 1;
        c->done = 1;
        c->ml_signal(c->ml, 0);
        return;
    }
    if (!info || c->err) return;
    if (c->count > 0 && la_json_append_str(c->buf, c->cap, &c->pos, ",") != 0) { c->err = 1; return; }
    char head[64];
    snprintf(head, sizeof(head), "{\"index\":%u,\"source\":%u,", info->index, info->source);
    if (la_json_append_str(c->buf, c->cap, &c->pos, head) != 0 ||
        la_append_proplist_json(c, info->proplist) != 0 ||
        la_json_append_str(c->buf, c->cap, &c->pos, "}") != 0) {
        c->err = 1;
        return;
    }
    c->count++;
}

static void la_list_srv_cb(void *ctx, const struct n3k0_pa_server_info *info, void *ud) {
    (void)ctx;
    LaListCtx *c = (LaListCtx *)ud;
    if (!c) return;
    if (info) {
        if (info->default_sink_name) snprintf(c->def_sink, sizeof(c->def_sink), "%s", info->default_sink_name);
        if (info->default_source_name) snprintf(c->def_src, sizeof(c->def_src), "%s", info->default_source_name);
    }
    c->done = 1;
    c->ml_signal(c->ml, 0);
}

static void la_pa_success_cb(void *ctx, int success, void *ud) {
    (void)ctx;
    LaListCtx *c = (LaListCtx *)ud;
    if (!c) return;
    c->ok_val = success ? 1 : 0;
    c->done = 1;
    c->ml_signal(c->ml, 0);
}

static int la_list_wait_op(PaAsyncApi *pa, void *ctx, LaListCtx *lc, void *op) {
    if (!op) return -1;
    while (!lc->done) {
        int st = pa->ctx_get_state(ctx);
        if (st == N3K0_PA_CTX_FAILED || st == N3K0_PA_CTX_TERMINATED) {
            if (pa->op_cancel) pa->op_cancel(op);
            pa->op_unref(op);
            return -1;
        }
        pa->ml_wait(lc->ml);
    }
    pa->op_unref(op);
    return lc->err ? -1 : 0;
}

static int la_list_linux_devices_json(char *json_buf, size_t buf_cap) {
    if (!json_buf || buf_cap < 64) return -1;
    pthread_mutex_lock(&g_pa_ctl.lock);
    if (la_pa_ctl_ensure_locked() != 0) {
        pthread_mutex_unlock(&g_pa_ctl.lock);
        return -1;
    }
    LaListCtx lc;
    memset(&lc, 0, sizeof(lc));
    lc.ml = g_pa_ctl.ml;
    lc.ml_signal = g_pa_ctl.pa.ml_signal;
    lc.buf = json_buf;
    lc.cap = buf_cap;
    lc.include_index = 0;
    json_buf[0] = '\0';

    int rc = -1;
    g_pa_ctl.pa.ml_lock(g_pa_ctl.ml);
    if (la_json_append_str(lc.buf, lc.cap, &lc.pos, "{\"sources\":[") == 0) {
        lc.count = 0; lc.done = 0;
        void *op1 = g_pa_ctl.get_sources(g_pa_ctl.ctx, la_list_dev_cb, &lc);
        if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op1) == 0 &&
            la_json_append_str(lc.buf, lc.cap, &lc.pos, "],\"sinks\":[") == 0) {
            lc.count = 0; lc.done = 0;
            void *op2 = g_pa_ctl.get_sinks(g_pa_ctl.ctx, la_list_dev_cb, &lc);
            if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op2) == 0) {
                lc.done = 0;
                void *op3 = g_pa_ctl.get_srv(g_pa_ctl.ctx, la_list_srv_cb, &lc);
                if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op3) == 0 &&
                    la_json_append_str(lc.buf, lc.cap, &lc.pos, "],\"default_source\":") == 0 &&
                    la_json_append_esc(lc.buf, lc.cap, &lc.pos, lc.def_src) == 0 &&
                    la_json_append_str(lc.buf, lc.cap, &lc.pos, ",\"default_sink\":") == 0 &&
                    la_json_append_esc(lc.buf, lc.cap, &lc.pos, lc.def_sink) == 0 &&
                    la_json_append_str(lc.buf, lc.cap, &lc.pos, "}") == 0) {
                    rc = 0;
                }
            }
        }
    }
    g_pa_ctl.pa.ml_unlock(g_pa_ctl.ml);
    pthread_mutex_unlock(&g_pa_ctl.lock);
    return rc;
}

static int la_linux_graph_snapshot_json(char *json_buf, size_t buf_cap) {
    if (!json_buf || buf_cap < 128) return -1;
    pthread_mutex_lock(&g_pa_ctl.lock);
    if (la_pa_ctl_ensure_locked() != 0 || !g_pa_ctl.get_sink_inputs || !g_pa_ctl.get_source_outputs) {
        pthread_mutex_unlock(&g_pa_ctl.lock);
        return -1;
    }
    LaListCtx lc;
    memset(&lc, 0, sizeof(lc));
    lc.ml = g_pa_ctl.ml;
    lc.ml_signal = g_pa_ctl.pa.ml_signal;
    lc.proplist_gets = g_pa_ctl.proplist_gets;
    lc.buf = json_buf;
    lc.cap = buf_cap;
    lc.include_index = 1;
    json_buf[0] = '\0';

    int rc = -1;
    g_pa_ctl.pa.ml_lock(g_pa_ctl.ml);
    if (la_json_append_str(lc.buf, lc.cap, &lc.pos, "{\"sources\":[") == 0) {
        lc.count = 0; lc.done = 0;
        void *op1 = g_pa_ctl.get_sources(g_pa_ctl.ctx, la_list_dev_cb, &lc);
        if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op1) == 0 &&
            la_json_append_str(lc.buf, lc.cap, &lc.pos, "],\"sinks\":[") == 0) {
            lc.count = 0; lc.done = 0;
            void *op2 = g_pa_ctl.get_sinks(g_pa_ctl.ctx, la_list_dev_cb, &lc);
            if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op2) == 0 &&
                la_json_append_str(lc.buf, lc.cap, &lc.pos, "],\"source_outputs\":[") == 0) {
                lc.count = 0; lc.done = 0;
                void *op3 = g_pa_ctl.get_source_outputs(g_pa_ctl.ctx, la_list_source_output_cb, &lc);
                if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op3) == 0 &&
                    la_json_append_str(lc.buf, lc.cap, &lc.pos, "],\"sink_inputs\":[") == 0) {
                    lc.count = 0; lc.done = 0;
                    void *op4 = g_pa_ctl.get_sink_inputs(g_pa_ctl.ctx, la_list_sink_input_cb, &lc);
                    if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op4) == 0) {
                        lc.done = 0;
                        void *op5 = g_pa_ctl.get_srv(g_pa_ctl.ctx, la_list_srv_cb, &lc);
                        if (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op5) == 0 &&
                            la_json_append_str(lc.buf, lc.cap, &lc.pos, "],\"default_source\":") == 0 &&
                            la_json_append_esc(lc.buf, lc.cap, &lc.pos, lc.def_src) == 0 &&
                            la_json_append_str(lc.buf, lc.cap, &lc.pos, ",\"default_sink\":") == 0 &&
                            la_json_append_esc(lc.buf, lc.cap, &lc.pos, lc.def_sink) == 0 &&
                            la_json_append_str(lc.buf, lc.cap, &lc.pos, "}") == 0) {
                            rc = 0;
                        }
                    }
                }
            }
        }
    }
    g_pa_ctl.pa.ml_unlock(g_pa_ctl.ml);
    pthread_mutex_unlock(&g_pa_ctl.lock);
    return rc;
}

static uint64_t la_linux_graph_event_seq(void) {
    return __atomic_load_n(&g_pa_ctl.event_seq, __ATOMIC_ACQUIRE);
}

static int la_linux_set_default_source(const char *source_name) {
    if (!source_name || !source_name[0]) return -1;
    pthread_mutex_lock(&g_pa_ctl.lock);
    if (la_pa_ctl_ensure_locked() != 0 || !g_pa_ctl.set_def_source) {
        pthread_mutex_unlock(&g_pa_ctl.lock);
        return -1;
    }
    LaListCtx lc;
    memset(&lc, 0, sizeof(lc));
    lc.ml = g_pa_ctl.ml;
    lc.ml_signal = g_pa_ctl.pa.ml_signal;
    g_pa_ctl.pa.ml_lock(g_pa_ctl.ml);
    void *op = g_pa_ctl.set_def_source(g_pa_ctl.ctx, source_name, la_pa_success_cb, &lc);
    int rc = (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op) == 0 && lc.ok_val) ? 0 : -1;
    g_pa_ctl.pa.ml_unlock(g_pa_ctl.ml);
    pthread_mutex_unlock(&g_pa_ctl.lock);
    return rc;
}

static int la_linux_move_sink_input(uint32_t idx, const char *sink_name) {
    if (!sink_name || !sink_name[0]) return -1;
    pthread_mutex_lock(&g_pa_ctl.lock);
    if (la_pa_ctl_ensure_locked() != 0 || !g_pa_ctl.move_sink_input) {
        pthread_mutex_unlock(&g_pa_ctl.lock);
        return -1;
    }
    LaListCtx lc;
    memset(&lc, 0, sizeof(lc));
    lc.ml = g_pa_ctl.ml;
    lc.ml_signal = g_pa_ctl.pa.ml_signal;
    g_pa_ctl.pa.ml_lock(g_pa_ctl.ml);
    void *op = g_pa_ctl.move_sink_input(g_pa_ctl.ctx, idx, sink_name, la_pa_success_cb, &lc);
    int rc = (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op) == 0 && lc.ok_val) ? 0 : -1;
    g_pa_ctl.pa.ml_unlock(g_pa_ctl.ml);
    pthread_mutex_unlock(&g_pa_ctl.lock);
    return rc;
}

static int la_linux_move_source_output(uint32_t idx, const char *source_name) {
    if (!source_name || !source_name[0]) return -1;
    pthread_mutex_lock(&g_pa_ctl.lock);
    if (la_pa_ctl_ensure_locked() != 0 || !g_pa_ctl.move_source_output) {
        pthread_mutex_unlock(&g_pa_ctl.lock);
        return -1;
    }
    LaListCtx lc;
    memset(&lc, 0, sizeof(lc));
    lc.ml = g_pa_ctl.ml;
    lc.ml_signal = g_pa_ctl.pa.ml_signal;
    g_pa_ctl.pa.ml_lock(g_pa_ctl.ml);
    void *op = g_pa_ctl.move_source_output(g_pa_ctl.ctx, idx, source_name, la_pa_success_cb, &lc);
    int rc = (la_list_wait_op(&g_pa_ctl.pa, g_pa_ctl.ctx, &lc, op) == 0 && lc.ok_val) ? 0 : -1;
    g_pa_ctl.pa.ml_unlock(g_pa_ctl.ml);
    pthread_mutex_unlock(&g_pa_ctl.lock);
    return rc;
}

/* ------------------------------------------------------------------ */
/* Native In-Memory Linux Sample Player (PipeWire -> PulseAudio)      */
/* Targets selected Monitor Output device with zero temp WAV files    */
/* and sample-accurate playhead progress.                             */
/* ------------------------------------------------------------------ */
typedef struct {
    pthread_mutex_t lock;
    int backend; /* LA_PIPEWIRE or LA_PULSE_ASYNC */
    float *pcm;
    size_t total;
    size_t cursor;      /* atomic */
    size_t start_frame;
    uint32_t gain_bits; /* atomic IEEE-754 float */
    int playing;        /* atomic */
    int drain_blocks;   /* atomic */
    int pw_state;       /* atomic: N3K0_PW_STATE_* */
    PwApi pw;
    void *pw_loop;
    void *pw_stream;
    struct n3k0_pw_stream_events pw_ev;
    PaAsyncApi pa;
    void *pa_ml;
    void *pa_ctx;
    void *pa_st;
} LinuxSamplePlayer;

static LinuxSamplePlayer g_linux_sp = {.lock = PTHREAD_MUTEX_INITIALIZER};

static void la_sp_fill_stereo(LinuxSamplePlayer *sp, float *dst, uint32_t nf) {
    size_t cur = __atomic_load_n(&sp->cursor, __ATOMIC_ACQUIRE);
    size_t tot = sp->total;
    float gain = n3k0_load_f32_bits(&sp->gain_bits);
    if (!sp->pcm || cur >= tot || !__atomic_load_n(&sp->playing, __ATOMIC_ACQUIRE)) {
        memset(dst, 0, (size_t)nf * 2u * sizeof(float));
        if (cur >= tot) {
            int dr = __atomic_fetch_add(&sp->drain_blocks, 1, __ATOMIC_RELAXED) + 1;
            if (dr >= 3) __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
        }
        return;
    }
    uint32_t i = 0;
    for (; i < nf && cur < tot; i++, cur++) {
        float raw = sp->pcm[cur];
        float s = (isfinite(raw) ? raw : 0.0f) * gain;
        if (!isfinite(s)) s = 0.0f;
        /* Soft 64-sample fade-in/out to prevent clicks on start/seek/end */
        size_t rel = cur >= sp->start_frame ? (cur - sp->start_frame) : 0u;
        if (rel < 64u) s *= (float)rel / 64.0f;
        if (tot - cur <= 64u) s *= (float)(tot - cur) / 64.0f;
        dst[2u * i] = s;
        dst[2u * i + 1u] = s;
    }
    if (i < nf) {
        memset(dst + 2u * i, 0, (size_t)(nf - i) * 2u * sizeof(float));
    }
    __atomic_store_n(&sp->cursor, cur, __ATOMIC_RELEASE);
}

static void la_sp_pw_process(void *ud) {
    LinuxSamplePlayer *sp = (LinuxSamplePlayer *)ud;
    if (!sp || !sp->pw_stream) return;
    struct n3k0_pw_buffer *b = sp->pw.stream_dequeue(sp->pw_stream);
    if (!b) return;
    if (b->buffer && b->buffer->n_datas > 0u) {
        struct n3k0_spa_data *sd = &b->buffer->datas[0];
        uint32_t max_f = sd->maxsize / 8u;
        uint64_t req = sp->pw.has_requested ? b->requested : 0u;
        uint32_t nf = (req > 0u && req <= max_f) ? (uint32_t)req : (max_f < 512u ? max_f : 512u);
        if (sd->data && nf > 0u) {
            la_sp_fill_stereo(sp, (float *)sd->data, nf);
            if (sd->chunk) {
                sd->chunk->offset = 0u;
                sd->chunk->stride = 8;
                sd->chunk->size = nf * 8u;
            }
        }
    }
    sp->pw.stream_queue(sp->pw_stream, b);
}

static void la_sp_pw_state_cb(void *data, int old_s, int new_s, const char *err) {
    (void)old_s;
    (void)err;
    LinuxSamplePlayer *sp = (LinuxSamplePlayer *)data;
    if (!sp) return;
    __atomic_store_n(&sp->pw_state, new_s, __ATOMIC_RELEASE);
    if (new_s == N3K0_PW_STATE_ERROR) {
        __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
    }
}

static void la_sp_pa_ctx_cb(void *ctx, void *ud) {
    LinuxSamplePlayer *sp = (LinuxSamplePlayer *)ud;
    if (!sp) return;
    if (ctx && sp->pa.ctx_get_state) {
        int cs = sp->pa.ctx_get_state(ctx);
        if (cs == N3K0_PA_CTX_FAILED || cs == N3K0_PA_CTX_TERMINATED) {
            __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
        }
    }
    if (sp->pa_ml) sp->pa.ml_signal(sp->pa_ml, 0);
}

static void la_sp_pa_st_cb(void *st, void *ud) {
    LinuxSamplePlayer *sp = (LinuxSamplePlayer *)ud;
    if (!sp) return;
    if (st && sp->pa.st_get_state) {
        int ss = sp->pa.st_get_state(st);
        if (ss == N3K0_PA_ST_FAILED || ss == N3K0_PA_ST_TERMINATED) {
            __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
        }
    }
    if (sp->pa_ml) sp->pa.ml_signal(sp->pa_ml, 0);
}

static void la_sp_pa_write_cb(void *st, size_t nbytes, void *ud) {
    LinuxSamplePlayer *sp = (LinuxSamplePlayer *)ud;
    uint32_t nf = (uint32_t)(nbytes / 8u);
    float stereo[2048];
    uint32_t done = 0u;
    while (done < nf) {
        uint32_t chunk = nf - done;
        if (chunk > 1024u) chunk = 1024u;
        la_sp_fill_stereo(sp, stereo, chunk);
        if (sp->pa.st_write(st, stereo, (size_t)chunk * 8u, NULL, 0, N3K0_PA_SEEK_REL) < 0) break;
        done += chunk;
    }
}

static void la_sample_stop_locked(LinuxSamplePlayer *sp) {
    __atomic_store_n(&sp->playing, 0, __ATOMIC_RELEASE);
    if (sp->pw_loop) {
        sp->pw.tloop_stop(sp->pw_loop);
        if (sp->pw_stream) { sp->pw.stream_destroy(sp->pw_stream); sp->pw_stream = NULL; }
        sp->pw.tloop_destroy(sp->pw_loop);
        sp->pw_loop = NULL;
    }
    if (sp->pa_ml) sp->pa.ml_stop(sp->pa_ml);
    if (sp->pa_st) { sp->pa.st_disconnect(sp->pa_st); sp->pa.st_unref(sp->pa_st); sp->pa_st = NULL; }
    if (sp->pa_ctx) { sp->pa.ctx_disconnect(sp->pa_ctx); sp->pa.ctx_unref(sp->pa_ctx); sp->pa_ctx = NULL; }
    if (sp->pa_ml) { sp->pa.ml_free(sp->pa_ml); sp->pa_ml = NULL; }
    if (sp->pa.dl) { dlclose(sp->pa.dl); sp->pa.dl = NULL; }
    sp->backend = LA_NONE;
    free(sp->pcm);
    sp->pcm = NULL;
    __atomic_store_n(&sp->total, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&sp->cursor, 0u, __ATOMIC_RELEASE);
}

static void la_sample_stop(void) {
    pthread_mutex_lock(&g_linux_sp.lock);
    la_sample_stop_locked(&g_linux_sp);
    pthread_mutex_unlock(&g_linux_sp.lock);
}

static int la_sample_is_playing(void) {
    return __atomic_load_n(&g_linux_sp.playing, __ATOMIC_ACQUIRE);
}

static double la_sample_progress_frac(void) {
    size_t tot = __atomic_load_n(&g_linux_sp.total, __ATOMIC_ACQUIRE);
    if (tot == 0) return 0.0;
    size_t cur = __atomic_load_n(&g_linux_sp.cursor, __ATOMIC_ACQUIRE);
    if (cur >= tot) return 1.0;
    return (double)cur / (double)tot;
}

static int la_sample_play_f32(const float *pcm, size_t n_samples, const char *device_name,
                              float gain, double start_frac) {
    if (!pcm || n_samples == 0 || n_samples > SIZE_MAX / sizeof(float)) return -1;
    pthread_mutex_lock(&g_linux_sp.lock);
    la_sample_stop_locked(&g_linux_sp);

    float *copy = (float *)malloc(n_samples * sizeof(float));
    if (!copy) {
        pthread_mutex_unlock(&g_linux_sp.lock);
        return -1;
    }
    memcpy(copy, pcm, n_samples * sizeof(float));
    if (!isfinite(start_frac) || start_frac < 0.0) start_frac = 0.0;
    if (start_frac > 0.995) start_frac = 0.995;
    size_t start_f = (size_t)((double)n_samples * start_frac);
    if (start_f >= n_samples) start_f = 0;

    g_linux_sp.pcm = copy;
    g_linux_sp.start_frame = start_f;
    __atomic_store_n(&g_linux_sp.total, n_samples, __ATOMIC_RELEASE);
    __atomic_store_n(&g_linux_sp.cursor, start_f, __ATOMIC_RELEASE);
    __atomic_store_n(&g_linux_sp.drain_blocks, 0, __ATOMIC_RELEASE);
    float safe_gain = (isfinite(gain) && gain > 0.0f) ? (gain > 8.0f ? 8.0f : gain) : 1.0f;
    n3k0_store_f32_bits(&g_linux_sp.gain_bits, safe_gain);
    __atomic_store_n(&g_linux_sp.playing, 1, __ATOMIC_RELEASE);

    /* 1. Try native PipeWire first unless N3K0_AUDIO_BACKEND=pulse is requested */
    const char *be_pref = getenv("N3K0_AUDIO_BACKEND");
    int force_pa = (be_pref && (!strcmp(be_pref, "pulse") || !strcmp(be_pref, "pa")));
    if (!force_pa && la_acquire_pw_api(&g_linux_sp.pw) == 0) {
        __atomic_store_n(&g_linux_sp.pw_state, N3K0_PW_STATE_UNCONNECTED, __ATOMIC_RELEASE);
        g_linux_sp.pw_loop = g_linux_sp.pw.tloop_new("n3k0-audition", NULL);
        if (g_linux_sp.pw_loop) {
            memset(&g_linux_sp.pw_ev, 0, sizeof(g_linux_sp.pw_ev));
            g_linux_sp.pw_ev.version = 2u;
            g_linux_sp.pw_ev.state_changed = la_sp_pw_state_cb;
            g_linux_sp.pw_ev.process = la_sp_pw_process;
            g_linux_sp.pw.tloop_lock(g_linux_sp.pw_loop);
            void *props = g_linux_sp.pw.props_new("media.type", "Audio", "media.category", "Playback",
                                                  "media.role", "Test", "application.name", "N3K0 Voice Changer",
                                                  "node.name", "n3k0_audition_preview",
                                                  "node.description", "Test Lab Preview", NULL);
            if (props && device_name && device_name[0] && strcmp(device_name, "default") != 0) {
                g_linux_sp.pw.props_set(props, "target.object", device_name);
            }
            void *st = props ? g_linux_sp.pw.stream_new_simple(
                                   g_linux_sp.pw.tloop_get_loop(g_linux_sp.pw_loop),
                                   "Test Lab Preview", props, &g_linux_sp.pw_ev, &g_linux_sp)
                             : NULL;
            struct n3k0_spa_audio_fmt_pod pod;
            n3k0_build_pw_fmt_pod(&pod, 48000u, 2u);
            const struct n3k0_spa_pod *pp = &pod.pod;
            int flags = N3K0_PW_FLAG_AUTOCONNECT | N3K0_PW_FLAG_MAP_BUFFERS | N3K0_PW_FLAG_RT_PROCESS;
            if (st) {
                /* Publish pw_stream BEFORE stream_connect so N3K0_PW_FLAG_RT_PROCESS callback never races */
                g_linux_sp.pw_stream = st;
                g_linux_sp.backend = LA_PIPEWIRE;
            }
            if (st && g_linux_sp.pw.stream_connect(st, N3K0_PW_DIR_OUTPUT, 0xFFFFFFFFu, flags, &pp, 1u) == 0 &&
                g_linux_sp.pw.tloop_start(g_linux_sp.pw_loop) == 0) {
                g_linux_sp.pw.tloop_unlock(g_linux_sp.pw_loop);
                /* Wait briefly (<=200 ms) so PulseAudio-only hosts fall through cleanly if PW cannot connect */
                int pw_ok = 0;
                for (int w = 0; w < 20; w++) {
                    int ps = __atomic_load_n(&g_linux_sp.pw_state, __ATOMIC_ACQUIRE);
                    if (ps == N3K0_PW_STATE_STREAMING) { pw_ok = 1; break; }
                    if (ps == N3K0_PW_STATE_ERROR) break;
                    usleep(10000);
                }
                if (pw_ok) {
                    pthread_mutex_unlock(&g_linux_sp.lock);
                    return 0;
                }
                g_linux_sp.pw.tloop_stop(g_linux_sp.pw_loop);
                g_linux_sp.pw.stream_destroy(g_linux_sp.pw_stream);
                g_linux_sp.pw_stream = NULL;
                g_linux_sp.pw.tloop_destroy(g_linux_sp.pw_loop);
                g_linux_sp.pw_loop = NULL;
                g_linux_sp.backend = LA_NONE;
                __atomic_store_n(&g_linux_sp.cursor, start_f, __ATOMIC_RELEASE);
                __atomic_store_n(&g_linux_sp.drain_blocks, 0, __ATOMIC_RELEASE);
                __atomic_store_n(&g_linux_sp.playing, 1, __ATOMIC_RELEASE);
            } else {
                if (st) g_linux_sp.pw.stream_destroy(st);
                g_linux_sp.pw_stream = NULL;
                g_linux_sp.pw.tloop_unlock(g_linux_sp.pw_loop);
                g_linux_sp.pw.tloop_destroy(g_linux_sp.pw_loop);
                g_linux_sp.pw_loop = NULL;
                g_linux_sp.backend = LA_NONE;
            }
        }
    }

    /* 2. Fallback: PulseAudio async playback targeting device_name */
    if (n3k0_load_pa_async_api(&g_linux_sp.pa) == 0) {
        g_linux_sp.pa_ml = g_linux_sp.pa.ml_new();
        g_linux_sp.pa_ctx = g_linux_sp.pa_ml ? g_linux_sp.pa.ctx_new(g_linux_sp.pa.ml_get_api(g_linux_sp.pa_ml), "N3K0 Test Lab") : NULL;
        if (g_linux_sp.pa_ctx) {
            g_linux_sp.pa.ctx_set_state_cb(g_linux_sp.pa_ctx, la_sp_pa_ctx_cb, &g_linux_sp);
            g_linux_sp.pa.ml_lock(g_linux_sp.pa_ml);
            int ok = 0;
            if (g_linux_sp.pa.ml_start(g_linux_sp.pa_ml) == 0 &&
                g_linux_sp.pa.ctx_connect(g_linux_sp.pa_ctx, NULL, 0, NULL) == 0) {
                for (;;) {
                    int cs = g_linux_sp.pa.ctx_get_state(g_linux_sp.pa_ctx);
                    if (cs == N3K0_PA_CTX_READY) { ok = 1; break; }
                    if (cs == N3K0_PA_CTX_FAILED || cs == N3K0_PA_CTX_TERMINATED) break;
                    g_linux_sp.pa.ml_wait(g_linux_sp.pa_ml);
                }
            }
            if (ok) {
                N3k0PaSpec ss = {N3K0_PA_SAMPLE_F32LE, 48000u, 2};
                uint32_t blk = 512u * 2u * (uint32_t)sizeof(float);
                N3k0PaBufAttr attr = {blk * 4u, blk * 2u, blk, blk, (uint32_t)-1};
                void *st = g_linux_sp.pa.st_new(g_linux_sp.pa_ctx, "Test Lab Preview", &ss, NULL);
                if (st) {
                    g_linux_sp.pa.st_set_state_cb(st, la_sp_pa_st_cb, &g_linux_sp);
                    g_linux_sp.pa.st_set_write_cb(st, la_sp_pa_write_cb, &g_linux_sp);
                    const char *dev = (device_name && device_name[0] && strcmp(device_name, "default") != 0) ? device_name : NULL;
                    if (g_linux_sp.pa.st_connect_play(st, dev, &attr, N3K0_PA_FLAG_ADJ_LAT, NULL, NULL) == 0) {
                        g_linux_sp.pa_st = st;
                        g_linux_sp.backend = LA_PULSE_ASYNC;
                        g_linux_sp.pa.ml_unlock(g_linux_sp.pa_ml);
                        pthread_mutex_unlock(&g_linux_sp.lock);
                        return 0;
                    }
                    g_linux_sp.pa.st_unref(st);
                }
            }
            g_linux_sp.pa.ml_unlock(g_linux_sp.pa_ml);
        }
    }

    la_sample_stop_locked(&g_linux_sp);
    pthread_mutex_unlock(&g_linux_sp.lock);
    return -1;
}
#endif /* !_WIN32 */
#endif /* N3K0_LINUX_AUDIO_H */

/* ------------------------------------------------------------------ */
/* Shared lock-free OS wakeup primitive for N3K0 neural SPSC workers  */
/* Linux: eventfd + poll(-1/timeout)   Windows: auto-reset Event      */
/* ------------------------------------------------------------------ */
#ifndef N3K0_WAKE_H
#define N3K0_WAKE_H

#include <stdint.h>

#ifdef __linux__
#include <poll.h>
#include <sys/eventfd.h>
#include <time.h>
#include <unistd.h>
#elif defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#else
#include <time.h>
#include <unistd.h>
#endif

typedef struct {
#ifdef __linux__
    int fd;
#elif defined(_WIN32)
    HANDLE ev;
#else
    int unused;
#endif
} N3k0Wake;

static inline void n3k0_wake_reset(N3k0Wake *w) {
#ifdef __linux__
    w->fd = -1;
#elif defined(_WIN32)
    w->ev = NULL;
#else
    w->unused = 0;
#endif
}

static inline int n3k0_wake_is_open(const N3k0Wake *w) {
#ifdef __linux__
    return w->fd >= 0;
#elif defined(_WIN32)
    return w->ev != NULL;
#else
    (void)w;
    return 1;
#endif
}

static inline int n3k0_wake_init(N3k0Wake *w) {
#ifdef __linux__
    if (w->fd >= 0) return 0;
    w->fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    return w->fd >= 0 ? 0 : -1;
#elif defined(_WIN32)
    if (w->ev) return 0;
    w->ev = CreateEventA(NULL, FALSE, FALSE, NULL);
    return w->ev != NULL ? 0 : -1;
#else
    w->unused = 1;
    return 0;
#endif
}

static inline void n3k0_wake_signal(const N3k0Wake *w) {
#ifdef __linux__
    if (w->fd >= 0) {
        uint64_t one = 1;
        ssize_t r = write(w->fd, &one, sizeof(one));
        (void)r;
    }
#elif defined(_WIN32)
    if (w->ev) SetEvent(w->ev);
#else
    (void)w;
#endif
}

/* Fallback sleep when no eventfd/CreateEvent handle exists.
 * timeout_ms <= 0 uses a short slice (100 us Unix / 1 ms Windows) because
 * n3k0_wake_signal() is a no-op without an OS event handle and cannot interrupt
 * an infinite sleep. Positive timeouts are honored in full without clamping. */
static inline void n3k0_wake_sleep_fallback_ms(int timeout_ms) {
#ifdef _WIN32
    DWORD ms = (timeout_ms <= 0) ? 1u : (DWORD)timeout_ms;
    Sleep(ms);
#else
    struct timespec ts;
    if (timeout_ms <= 0) {
        ts.tv_sec = 0;
        ts.tv_nsec = 100000L; /* 100 us */
    } else {
        ts.tv_sec = timeout_ms / 1000;
        ts.tv_nsec = (long)(timeout_ms % 1000) * 1000000L;
    }
    nanosleep(&ts, NULL);
#endif
}

static inline void n3k0_wake_wait_ms(const N3k0Wake *w, int timeout_ms) {
#ifdef __linux__
    if (w->fd >= 0) {
        struct pollfd pfd = {.fd = w->fd, .events = POLLIN};
        if (poll(&pfd, 1, timeout_ms) > 0) {
            uint64_t v = 0;
            ssize_t r = read(w->fd, &v, sizeof(v));
            (void)r;
        }
    } else {
        n3k0_wake_sleep_fallback_ms(timeout_ms);
    }
#elif defined(_WIN32)
    if (w->ev) WaitForSingleObject(w->ev, timeout_ms < 0 ? INFINITE : (DWORD)timeout_ms);
    else n3k0_wake_sleep_fallback_ms(timeout_ms);
#else
    (void)w;
    n3k0_wake_sleep_fallback_ms(timeout_ms);
#endif
}

static inline void n3k0_wake_close(N3k0Wake *w) {
#ifdef __linux__
    if (w->fd >= 0) {
        close(w->fd);
        w->fd = -1;
    }
#elif defined(_WIN32)
    if (w->ev) {
        CloseHandle(w->ev);
        w->ev = NULL;
    }
#else
    w->unused = 0;
#endif
}

#endif /* N3K0_WAKE_H */

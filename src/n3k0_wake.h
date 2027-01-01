/* ------------------------------------------------------------------ */
/* Shared lock-free OS wakeup primitive for N3K0 neural SPSC workers  */
/* Linux: eventfd + poll(-1/timeout)   Windows: auto-reset Event      */
/* ------------------------------------------------------------------ */
#ifndef N3K0_WAKE_H
#define N3K0_WAKE_H

#include <stdint.h>

#ifdef __linux__
#include <errno.h>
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
#include <errno.h>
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
 * timeout_ms <= 0 uses a short slice (100 us Unix / 1 ms Windows) so non-positive
 * timeouts never hang when no OS wakeup handle exists. Positive timeouts are
 * honored in full, retrying nanosleep() across EINTR. */
static inline void n3k0_wake_sleep_fallback_ms(int timeout_ms) {
#ifdef _WIN32
    DWORD ms = (timeout_ms <= 0) ? 1u : (DWORD)timeout_ms;
    Sleep(ms);
#else
    struct timespec ts, rem;
    if (timeout_ms <= 0) {
        ts.tv_sec = 0;
        ts.tv_nsec = 100000L; /* 100 us */
    } else {
        ts.tv_sec = timeout_ms / 1000;
        ts.tv_nsec = (long)(timeout_ms % 1000) * 1000000L;
    }
    while (nanosleep(&ts, &rem) == -1 && errno == EINTR) {
        ts = rem;
    }
#endif
}

/* Waits for a wakeup signal up to timeout_ms milliseconds.
 * Non-positive timeouts (<= 0) never block indefinitely on any backend: they perform
 * a non-blocking poll when an OS wakeup handle is open, or a short yield slice on fallback. */
static inline void n3k0_wake_wait_ms(const N3k0Wake *w, int timeout_ms) {
    int eff_ms = timeout_ms < 0 ? 0 : timeout_ms;
#ifdef __linux__
    if (w->fd >= 0) {
        struct pollfd pfd = {.fd = w->fd, .events = POLLIN};
        int rem_ms = eff_ms;
        struct timespec deadline;
        int have_deadline = 0;
        if (rem_ms > 0 && clock_gettime(CLOCK_MONOTONIC, &deadline) == 0) {
            deadline.tv_sec += rem_ms / 1000;
            deadline.tv_nsec += (long)(rem_ms % 1000) * 1000000L;
            if (deadline.tv_nsec >= 1000000000L) {
                deadline.tv_sec += 1;
                deadline.tv_nsec -= 1000000000L;
            }
            have_deadline = 1;
        }
        for (;;) {
            int pr = poll(&pfd, 1, rem_ms);
            if (pr > 0) {
                uint64_t v = 0;
                ssize_t r = read(w->fd, &v, sizeof(v));
                (void)r;
                break;
            }
            if (pr == -1 && errno == EINTR && have_deadline) {
                struct timespec now;
                if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) break;
                int64_t diff_ms = (int64_t)(deadline.tv_sec - now.tv_sec) * 1000
                                + (int64_t)(deadline.tv_nsec - now.tv_nsec) / 1000000;
                if (diff_ms <= 0) break;
                rem_ms = (diff_ms > 2147483647LL) ? 2147483647 : (int)diff_ms;
                continue;
            }
            break;
        }
    } else {
        n3k0_wake_sleep_fallback_ms(eff_ms);
    }
#elif defined(_WIN32)
    if (w->ev) WaitForSingleObject(w->ev, (DWORD)eff_ms);
    else n3k0_wake_sleep_fallback_ms(eff_ms);
#else
    (void)w;
    n3k0_wake_sleep_fallback_ms(eff_ms);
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

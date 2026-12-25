/* ------------------------------------------------------------------ */
/* N3K0 Structured Logging Hook (zero fprintf-to-nowhere in live host)*/
/* Routes subsystem INFO/WARN/ERROR messages through the active host  */
/* callback when embedded, falling back cleanly to stderr in CLI mode.*/
/* ------------------------------------------------------------------ */
#ifndef N3K0_LOG_H
#define N3K0_LOG_H

#ifdef __cplusplus
extern "C" {
#endif

enum {
    N3K0_LOG_INFO  = 0,
    N3K0_LOG_WARN  = 1,
    N3K0_LOG_ERROR = 2
};

typedef void (*N3k0LogFn)(int level, const char *msg, void *user);

void n3k0_log_set_cb(N3k0LogFn fn, void *user);
void n3k0_log_set_thread_suppress(int suppress);

#if defined(__MINGW32__) && defined(__MINGW_PRINTF_FORMAT)
__attribute__((format(__MINGW_PRINTF_FORMAT, 2, 3)))
#elif defined(__GNUC__) || defined(__clang__)
__attribute__((format(printf, 2, 3)))
#endif
void n3k0_logf(int level, const char *fmt, ...);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_LOG_H */

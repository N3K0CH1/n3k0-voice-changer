/*
 * N3K0 Live Voice Changer — Standalone CLI Realtime & Offline Engine
 *
 * Thin CLI driver over modular C11 translation units:
 *   src/n3k0_dsp_core.c   — reentrant DSP pipeline + unified latency/telemetry
 *   src/n3k0_neural.c     — GTCRN + FlashSR + RVC v2 ONNX subsystem
 *   src/n3k0_session.c    — zero-global N3k0Session + async WAV recorders
 *   src/n3k0_linux_audio.c / src/n3k0_win_audio.c (+ src/n3k0_miniaudio.c)
 */
#ifndef _WIN32
#define _GNU_SOURCE
#include <poll.h>
#ifdef __linux__
#include <sys/prctl.h>
#endif
#include <unistd.h>
#else
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "src/n3k0_params.h"
#include "src/n3k0_engine_internal.h"
#include "src/n3k0_session.h"
#ifdef _WIN32
#include "src/n3k0_win_audio.h"
#else
#include "src/n3k0_linux_audio.h"
#endif

/* Async-signal-safe active session pointer & inflight counter for SIGINT/SIGTERM */
static N3k0Session *volatile g_cli_sig_sess = NULL;
static int g_cli_sig_inflight = 0;

static void handle_sig(int sig) {
    (void)sig;
    __atomic_fetch_add(&g_cli_sig_inflight, 1, __ATOMIC_SEQ_CST);
    N3k0Session *s = __atomic_load_n(&g_cli_sig_sess, __ATOMIC_SEQ_CST);
    if (s) n3k0_session_signal_stop(s);
    __atomic_fetch_sub(&g_cli_sig_inflight, 1, __ATOMIC_RELEASE);
}

/* ------------------------------------------------------------------ */
/* Telemetry Formatter (backed by unified n3k0_engine_snapshot_telemetry) */
/* ------------------------------------------------------------------ */
static void cli_emit_meter(N3k0Engine *e, FILE *fp) {
    N3k0FullTelemetry t;
    if (!n3k0_engine_snapshot_telemetry(e, 0u, 0, &t)) return;
    fprintf(fp,
            "METER in=%.1f inpk=%.1f out=%.1f peak=%.1f gate=%.2f f0=%.1f f0est=%.1f st=%.2f pready=%d pprog=%.2f "
            "formant=%.3f timbre=%.0f tprog=%.2f gthr=%.1f noise=%.1f lvl=%.1f ct=%.2f h1=%.1f lat=%.0f bk=%d "
            "vbins=%d sw=%d h12=%.1f conf=%.2f rep=%d np=%d f1=%.0f f2=%.0f dn=%.2f dnm=%d dng=%.1f gr=%.1f "
            "rvc=%d rvc_ms=%.1f rvc_ep=%d rvc_sr=%d xrun=%u\n",
            t.in_db, t.in_pk_db, t.out_db, t.out_pk_db, t.gate_gain, t.f0_hz, t.f0_est_hz, t.cur_st,
            t.pready, t.pprog, t.formant_cur, t.timbre_est, t.tprog, t.gthr_db, t.noise_db, t.lvl_gain_db,
            t.contour_st, t.h1_boost_db, t.lat_ms, t.backend, t.vbins, t.spk_sw, t.h12_ema, t.prof_conf,
            t.relearn_epoch, t.np_state, t.f1_hz, t.f2_hz, t.denoise, t.denoise_mode, t.dn_att_db,
            t.comp_gr_db, t.rvc_state, t.rvc_ms, t.rvc_ep, t.rvc_sr, t.io_xruns);
    if (t.spec_valid) {
        fprintf(fp, "SPEC pre=");
        for (int b = 0; b < 32; b++)
            fprintf(fp, "%d%c", (int)llround((double)t.spec_pre[b]), (b + 1 == 32) ? ' ' : ',');
        fprintf(fp, "post=");
        for (int b = 0; b < 32; b++)
            fprintf(fp, "%d%c", (int)llround((double)t.spec_post[b]), (b + 1 == 32) ? '\n' : ',');
    }
    fflush(fp);
}

static int parse_kv(const char *kv, int *out_id, double *out_val) {
    if (!kv || !out_id || !out_val) return -1;
    char key[64];
    const char *eq = strchr(kv, '=');
    if (!eq || eq == kv || (size_t)(eq - kv) >= sizeof(key)) return -1;
    memcpy(key, kv, (size_t)(eq - kv));
    key[eq - kv] = '\0';
    char *end = NULL;
    double val = strtod(eq + 1, &end);
    if (end == eq + 1 || *end != '\0' || !isfinite(val)) return -1;
    int id = n3k0_param_id_from_key(key);
    if (id < 0) return -1;
    *out_id = id;
    *out_val = val;
    return 0;
}

/* ------------------------------------------------------------------ */
/* Live Stdin Control Thread (operates strictly on N3k0Session *)     */
/* ------------------------------------------------------------------ */
static void handle_line(N3k0Session *s, char *line) {
    size_t l = strlen(line);
    while (l > 0 && (line[l - 1] == '\n' || line[l - 1] == '\r')) line[--l] = '\0';
    char cmd[32], key[64];
    double v;
    if (!strcmp(line, "quit")) {
        n3k0_session_request_stop(s);
        return;
    }
    if (!strcmp(line, "rvc_unload")) {
        n3k0_session_rvc_unload(s);
        return;
    }
    if (!strcmp(line, "meanvc_unload")) {
        n3k0_session_meanvc_unload(s);
        return;
    }
    if (!strcmp(line, "pcnsf_unload")) {
        n3k0_session_pcnsf_unload(s);
        return;
    }
    if (!strncmp(line, "pcnsf_load ", 11) && line[11] != '\0') {
        n3k0_session_pcnsf_load(s, line + 11);
        return;
    }
    if (!strcmp(line, "seedvc_unload")) {
        n3k0_session_seedvc_unload(s);
        return;
    }
    if (!strncmp(line, "seedvc_load ", 12) && line[12] != '\0') {
        char *bar = strchr(line + 12, '|');
        if (bar) {
            *bar = '\0';
            n3k0_session_seedvc_load(s, line + 12, bar + 1);
        }
        return;
    }
    if (!strncmp(line, "meanvc_load ", 12) && line[12] != '\0') {
        char *parts[4] = {NULL, NULL, NULL, NULL};
        char *cur = line + 12;
        for (int i = 0; i < 4; i++) {
            parts[i] = cur;
            char *bar = strchr(cur, '|');
            if (!bar) break;
            *bar = '\0';
            cur = bar + 1;
        }
        int preset = (parts[3] && parts[3][0]) ? atoi(parts[3]) : 0;
        n3k0_session_meanvc_load(s, parts[0] ? parts[0] : "", parts[1] ? parts[1] : "",
                                 parts[2] ? parts[2] : "", preset);
        return;
    }
    if (!strncmp(line, "rvc_load ", 9) && line[9] != '\0') {
        char *parts[5] = {NULL, NULL, NULL, NULL, NULL};
        char *cur = line + 9;
        for (int i = 0; i < 5; i++) {
            parts[i] = cur;
            char *bar = strchr(cur, '|');
            if (!bar) break;
            *bar = '\0';
            cur = bar + 1;
        }
        n3k0_session_rvc_load(s, parts[0] ? parts[0] : "", parts[4] ? parts[4] : "",
                              parts[1] ? parts[1] : "", parts[2] ? parts[2] : "",
                              parts[3] ? parts[3] : "");
        return;
    }
    if (!strcmp(line, "record_stop")) {
        n3k0_session_record_stop(s);
        return;
    }
    if (!strncmp(line, "record_pair ", 12) && line[12] != '\0') {
        char *bar = strchr(line + 12, '|');
        if (bar) {
            *bar = '\0';
            n3k0_session_record_start_pair(s, line + 12, bar + 1);
        } else {
            n3k0_session_record_start_pair(s, line + 12, "");
        }
        return;
    }
    if (!strncmp(line, "record_dry ", 11) && line[11] != '\0') {
        n3k0_session_record_start_dry(s, line + 11);
        return;
    }
    if (!strncmp(line, "record ", 7) && line[7] != '\0') {
        n3k0_session_record_start_wet(s, line + 7);
        return;
    }
    if (!strncmp(line, "batch ", 6) && line[6] != '\0') {
        N3k0ParamKv items[64];
        int count = 0;
        char *cur = line + 6;
        while (*cur && count < 64) {
            char *semi = strchr(cur, ';');
            if (semi) *semi = '\0';
            int id = -1;
            double val = 0.0;
            if (*cur && parse_kv(cur, &id, &val) == 0) {
                items[count].id = id;
                items[count].val = val;
                count++;
            }
            if (!semi) break;
            cur = semi + 1;
        }
        if (count > 0) n3k0_session_set_params_id_batch(s, items, count);
        return;
    }
    if (sscanf(line, "%31s %63s %lf", cmd, key, &v) == 3 && !strcmp(cmd, "set")) {
        n3k0_session_set_param_key(s, key, v);
    }
}

static void *stdin_thread(void *arg) {
    N3k0Session *s = (N3k0Session *)arg;
#ifdef _WIN32
    HANDLE hIn = GetStdHandle(STD_INPUT_HANDLE);
    char buf[4096];
    size_t len = 0;
    DWORD ftype = (hIn != INVALID_HANDLE_VALUE && hIn != NULL) ? GetFileType(hIn) : FILE_TYPE_UNKNOWN;
    DWORD mode = 0;
    int is_console = (ftype == FILE_TYPE_CHAR && GetConsoleMode(hIn, &mode));
    int is_pipe = (ftype == FILE_TYPE_PIPE);
    int discard = 0;
    while (n3k0_session_is_running(s) && hIn != INVALID_HANDLE_VALUE && hIn != NULL) {
        if (is_console) {
            DWORD wr = WaitForSingleObject(hIn, 50);
            if (wr == WAIT_TIMEOUT) continue;
            if (wr != WAIT_OBJECT_0) break;
            INPUT_RECORD ir;
            DWORD nev = 0;
            if (!ReadConsoleInputW(hIn, &ir, 1, &nev) || nev == 0) continue;
            if (ir.EventType != KEY_EVENT || !ir.Event.KeyEvent.bKeyDown) continue;
            wchar_t wc = ir.Event.KeyEvent.uChar.UnicodeChar;
            if (wc == L'\r' || wc == L'\n') {
                buf[len] = '\0';
                if (!discard) handle_line(s, buf);
                len = 0;
                discard = 0;
            } else if (wc == L'\b' && len > 0) {
                do { len--; } while (len > 0 && (buf[len] & 0xC0) == 0x80);
            } else if (wc >= 0x20) {
                char u8[4];
                int nu = WideCharToMultiByte(CP_UTF8, 0, &wc, 1, u8, sizeof(u8), NULL, NULL);
                if (nu > 0) {
                    if (len + (size_t)nu < sizeof(buf)) {
                        memcpy(buf + len, u8, (size_t)nu);
                        len += (size_t)nu;
                    } else {
                        discard = 1;
                    }
                }
            }
            continue;
        } else if (is_pipe) {
            DWORD avail = 0;
            if (!PeekNamedPipe(hIn, NULL, 0, NULL, &avail, NULL)) {
                n3k0_session_request_stop(s);
                break;
            }
            if (avail == 0) {
                Sleep(25);
                continue;
            }
        } else if (ftype != FILE_TYPE_DISK) {
            Sleep(50);
            continue;
        }
        DWORD nread = 0;
        if (!ReadFile(hIn, buf + len, (DWORD)(sizeof(buf) - 1 - len), &nread, NULL) || nread == 0) {
            if (ftype == FILE_TYPE_DISK) break;
            n3k0_session_request_stop(s);
            break;
        }
        len += (size_t)nread;
        buf[len] = '\0';
        char *start = buf, *nl;
        while ((nl = strchr(start, '\n')) != NULL) {
            *nl = '\0';
            if (!discard) handle_line(s, start);
            discard = 0;
            start = nl + 1;
        }
        len = strlen(start);
        memmove(buf, start, len);
        if (len >= sizeof(buf) - 1) {
            len = 0;
            discard = 1;
        }
    }
    return NULL;
#else
    /* Mask SIGINT/SIGTERM on the stdin worker so signals always deliver on the main thread */
    sigset_t mask;
    sigemptyset(&mask);
    sigaddset(&mask, SIGINT);
    sigaddset(&mask, SIGTERM);
    pthread_sigmask(SIG_BLOCK, &mask, NULL);
    char buf[4096];
    size_t len = 0;
    int discard = 0;
    struct pollfd pfd = {.fd = STDIN_FILENO, .events = POLLIN};
    while (n3k0_session_is_running(s)) {
        int rc = poll(&pfd, 1, 100);
        if (rc < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (rc == 0) continue;
        ssize_t n = read(STDIN_FILENO, buf + len, sizeof(buf) - 1 - len);
        if (n < 0) {
            if (errno == EINTR || errno == EAGAIN) continue;
            n3k0_session_request_stop(s);
            break;
        }
        if (n == 0) {
            n3k0_session_request_stop(s);
            break;
        }
        len += (size_t)n;
        buf[len] = '\0';
        char *start = buf, *nl;
        while ((nl = strchr(start, '\n')) != NULL) {
            *nl = '\0';
            if (!discard) handle_line(s, start);
            discard = 0;
            start = nl + 1;
        }
        len = strlen(start);
        memmove(buf, start, len);
        if (len >= sizeof(buf) - 1) {
            len = 0;
            discard = 1;
        }
    }
    return NULL;
#endif
}

/* ------------------------------------------------------------------ */
/* Offline CLI Mode (heap-allocated Engine — zero 3.81 MB .bss bloat) */
/* ------------------------------------------------------------------ */
typedef struct {
    double t;
    const char *kv;
    int done;
} CliSchedAt;

static int run_offline(const char *inp, const char *outp, const N3k0EngineInitOpts *opts,
                       FILE *f0dump, CliSchedAt *at, int n_at) {
    FILE *fi = n3k0_fopen_utf8(inp, "rb");
    FILE *fo = n3k0_fopen_utf8(outp, "wb");
    if (!fi || !fo) {
        fprintf(stderr, "ERROR cannot open offline files\n");
        if (fi) fclose(fi);
        if (fo) fclose(fo);
        return 1;
    }
    N3k0Engine *e = n3k0_engine_create(opts);
    if (!e) {
        fclose(fi);
        fclose(fo);
        return 1;
    }
    if (f0dump) n3k0_engine_set_f0dump(e, f0dump);

    unsigned init_lat = n3k0_engine_calc_initial_offline_latency(e);
    fprintf(stderr, "READY latency_ms=%.1f latency_samples=%u mode=%s\n",
            1000.0 * (double)init_lat / (double)SAMPLE_RATE, init_lat,
            opts->low_latency ? "short" : "standard");
    fflush(stderr);

    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    size_t n;
    long blocks = 0;
    int io_err = 0;
    while ((n = fread(in, sizeof(float), BLOCK_SIZE, fi)) > 0) {
        for (size_t i = n; i < BLOCK_SIZE; i++) in[i] = 0.0f;
        for (int k = 0; k < n_at; k++) {
            if (!at[k].done && (double)blocks * BLOCK_SIZE / SAMPLE_RATE >= at[k].t) {
                int id = -1;
                double val = 0.0;
                if (parse_kv(at[k].kv, &id, &val) == 0) {
                    n3k0_engine_set_param_id_rt(e, id, val);
                } else {
                    fprintf(stderr, "WARN ignored invalid --set-at '%s'\n", at[k].kv);
                }
                at[k].done = 1;
            }
        }
        n3k0_engine_process(e, in, out);
        if (fwrite(out, sizeof(float), BLOCK_SIZE, fo) != BLOCK_SIZE) {
            io_err = 1;
            break;
        }
        if (++blocks % 94 == 0) cli_emit_meter(e, stdout);
    }
    if (ferror(fi) || ferror(fo)) io_err = 1;

    N3k0OfflineStats st;
    memset(&st, 0, sizeof(st));
    n3k0_engine_fill_offline_stats(e, &st);
    fclose(fi);
    if (fclose(fo) != 0) io_err = 1;
    n3k0_engine_destroy(e);
    if (io_err) {
        fprintf(stderr, "ERROR offline I/O failed\n");
        return 1;
    }
    fprintf(stderr,
            "DONE underflows_dry=%u f0_est=%.1f shift_st=%.2f timbre=%.0f "
            "formant=%.3f noise=%.1f gthr=%.1f lvl=%.1f sf_voiced=%.3f sf_fric=%.3f h12=%.1f h1boost=%.1f "
            "ps_underflows=%u ps_voiced=%.3f backend=%s ps_lat=%d final_latency=%u vbins=%d sw=%d "
            "rvc_ms=%.1f rvc_sr=%d\n",
            st.underflows_dry, st.f0_est, st.shift_st, st.timbre, st.formant, st.noise_db, st.gthr_db,
            st.lvl_gain_db, st.sf_voiced, st.sf_fric, st.h12_ema, st.h1_boost_db, st.ps_underflows,
            st.ps_voiced,
            st.backend == 5 ? "pcnsf"
            : (st.backend == 4 ? "seedvc2"
            : (st.backend == 3 ? "meanvc2"
            : (st.backend == 2 ? "rvc"
            : (st.backend == 1 ? "psola" : "cepstral")))),
            st.ps_lat, st.final_latency_samples, st.vbins, st.spk_sw, st.rvc_ms, st.rvc_sr);
    return 0;
}

static void cli_session_event(int kind, const char *msg, void *user) {
    (void)user;
    if (kind == N3K0_SESS_READY) fprintf(stderr, "READY %s\n", msg);
    else if (kind == N3K0_SESS_WARN) fprintf(stderr, "WARN %s\n", msg);
    else if (kind == N3K0_SESS_ERROR) fprintf(stderr, "ERROR %s\n", msg);
    fflush(stderr);
}

static void cli_session_meter(N3k0Engine *e, void *user) {
    (void)user;
    cli_emit_meter(e, stdout);
}

int main(int argc, char **argv) {
#ifdef _WIN32
    n3k0_win_utf8_argv(&argc, &argv);
#endif
    const char *in_dev = NULL, *out_dev = NULL, *mon_dev = NULL, *off_in = NULL, *off_out = NULL;
    const char *rvc_voice = NULL, *rvc_voice2 = NULL, *rvc_vec = NULL, *rvc_fcpe = NULL, *rvc_index = NULL;
    const char *meanvc_dir = NULL, *meanvc_ref = NULL, *meanvc_ref2 = NULL;
    const char *pcnsf_model = NULL, *seedvc_dir = NULL, *seedvc_ref = NULL;
    int low_latency = 0, list_devs = 0, echo_cancel = 0, force_np_pipe = 0;
    double f0_init = 0.0, timbre_init = 0.0, h12_init = NAN, conf_init = NAN;
    FILE *f0dump = NULL;
    Params init_p = n3k0_params_default();
    int dummy_rl = 0;
    CliSchedAt sched[32];
    int n_sched = 0;
    memset(sched, 0, sizeof(sched));

    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--in") && i + 1 < argc) in_dev = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out_dev = argv[++i];
        else if (!strcmp(argv[i], "--mon") && i + 1 < argc) mon_dev = argv[++i];
        else if (!strcmp(argv[i], "--low-latency") && i + 1 < argc) low_latency = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--echo-cancel") && i + 1 < argc) echo_cancel = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--list-devices")) list_devs = 1;
        else if (!strcmp(argv[i], "--np-pipe")) force_np_pipe = 1;
        else if (!strcmp(argv[i], "--f0-init") && i + 1 < argc) f0_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--timbre-init") && i + 1 < argc) timbre_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--h12-init") && i + 1 < argc) h12_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--conf-init") && i + 1 < argc) conf_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--rvc-voice") && i + 1 < argc) rvc_voice = argv[++i];
        else if (!strcmp(argv[i], "--rvc-voice2") && i + 1 < argc) rvc_voice2 = argv[++i];
        else if (!strcmp(argv[i], "--rvc-vec") && i + 1 < argc) rvc_vec = argv[++i];
        else if (!strcmp(argv[i], "--rvc-fcpe") && i + 1 < argc) rvc_fcpe = argv[++i];
        else if (!strcmp(argv[i], "--rvc-index") && i + 1 < argc) rvc_index = argv[++i];
        else if (!strcmp(argv[i], "--meanvc-dir") && i + 1 < argc) meanvc_dir = argv[++i];
        else if (!strcmp(argv[i], "--meanvc-ref") && i + 1 < argc) meanvc_ref = argv[++i];
        else if (!strcmp(argv[i], "--meanvc-ref2") && i + 1 < argc) meanvc_ref2 = argv[++i];
        else if (!strcmp(argv[i], "--pcnsf-model") && i + 1 < argc) pcnsf_model = argv[++i];
        else if (!strcmp(argv[i], "--seedvc-dir") && i + 1 < argc) seedvc_dir = argv[++i];
        else if (!strcmp(argv[i], "--seedvc-ref") && i + 1 < argc) seedvc_ref = argv[++i];
        else if (!strcmp(argv[i], "--set") && i + 1 < argc) {
            const char *kv = argv[++i];
            int id = -1;
            double val = 0.0;
            if (parse_kv(kv, &id, &val) != 0 || !n3k0_apply_param_id(&init_p, &dummy_rl, id, val)) {
                fprintf(stderr, "WARN bad --set '%s'\n", kv);
            }
        } else if (!strcmp(argv[i], "--offline") && i + 2 < argc) {
            off_in = argv[++i];
            off_out = argv[++i];
        } else if (!strcmp(argv[i], "--dump-f0") && i + 1 < argc) {
            const char *fp_path = argv[++i];
            if (f0dump) fclose(f0dump);
            f0dump = n3k0_fopen_utf8(fp_path, "w");
            if (!f0dump) {
                fprintf(stderr, "WARN cannot open --dump-f0 '%s'\n", fp_path);
                fflush(stderr);
            }
        } else if (!strcmp(argv[i], "--set-at") && i + 1 < argc) {
            const char *a = argv[++i], *c = strchr(a, ':');
            char *end = NULL;
            double ts = c ? strtod(a, &end) : -1.0;
            if (!c || end == a || end != c || !isfinite(ts) || ts < 0.0) {
                fprintf(stderr, "WARN ignored invalid --set-at '%s'\n", a);
                fflush(stderr);
            } else if (n_sched >= 32) {
                fprintf(stderr, "WARN ignoring extra --set-at '%s' (max 32)\n", a);
                fflush(stderr);
            } else {
                sched[n_sched].t = ts;
                sched[n_sched].kv = c + 1;
                n_sched++;
            }
        }
    }

    if (off_in) {
        N3k0EngineInitOpts opts;
        memset(&opts, 0, sizeof(opts));
        opts.initial_params = init_p;
        opts.low_latency = low_latency ? 1 : 0;
        opts.is_offline = 1;
        opts.force_np_pipe = force_np_pipe;
        opts.f0_init = f0_init;
        opts.timbre_init = timbre_init;
        opts.h12_init = h12_init;
        opts.conf_init = conf_init;
        opts.rvc_voice = rvc_voice;
        opts.rvc_voice2 = rvc_voice2;
        opts.rvc_vec = rvc_vec;
        opts.rvc_fcpe = rvc_fcpe;
        opts.rvc_index = rvc_index;
        opts.meanvc_dir = meanvc_dir;
        opts.meanvc_ref = meanvc_ref;
        opts.meanvc_ref2 = meanvc_ref2;
        opts.pcnsf_model = pcnsf_model;
        opts.load_pcnsf = init_p.pcnsf_enable ? 1 : 0;
        for (int k = 0; k < n_sched; k++) {
            int sid = -1;
            double sval = 0.0;
            if (parse_kv(sched[k].kv, &sid, &sval) == 0 && sid == N3K0_PARAM_PCNSF_ENABLE && sval > 0.5)
                opts.load_pcnsf = 1;
        }
        opts.seedvc_dir = seedvc_dir;
        opts.seedvc_ref = seedvc_ref;
        int rc = run_offline(off_in, off_out, &opts, f0dump, sched, n_sched);
        if (f0dump) fclose(f0dump);
        return rc;
    }

    if (n_sched > 0) {
        fprintf(stderr, "WARN --set-at is only supported in --offline mode (ignoring %d scheduled change%s)\n",
                n_sched, n_sched == 1 ? "" : "s");
        fflush(stderr);
    }

#ifdef _WIN32
    if (list_devs) {
        char *buf = (char *)malloc(65536);
        int rc = 1;
        if (buf && n3k0_win_list_devices_json(buf, 65536) == 0) {
            printf("%s\n", buf);
            fflush(stdout);
            rc = 0;
        } else {
            fprintf(stderr, "ERROR cannot enumerate WASAPI devices\n");
        }
        free(buf);
        if (f0dump) fclose(f0dump);
        return rc;
    }
#else
    if (list_devs) {
        char *buf = (char *)malloc(131072);
        int rc = 1;
        if (buf && n3k0_la_list_devices_json(buf, 131072) == 0) {
            printf("%s\n", buf);
            fflush(stdout);
            rc = 0;
        } else {
            fprintf(stderr, "ERROR cannot enumerate Linux audio devices\n");
        }
        free(buf);
        if (f0dump) fclose(f0dump);
        return rc;
    }
#endif

    if (!in_dev || !out_dev) {
        fprintf(stderr, "Usage: %s --in <source> --out <virtual-sink> [--mon <sink>] [--low-latency 0|1] "
                        "[--echo-cancel 0|1] [--f0-init Hz] [--timbre-init Hz] [--h12-init dB] [--conf-init 0..1] "
                        "[--set key=value ...]\n",
                argv[0]);
        if (f0dump) fclose(f0dump);
        return 1;
    }

#ifndef _WIN32
#ifdef __linux__
    prctl(PR_SET_PDEATHSIG, SIGTERM);
#endif
    const char *prev_pp = getenv("PULSE_PROP");
    if (prev_pp && prev_pp[0]) {
        int need_rec = !strstr(prev_pp, "node.dont-reconnect");
        int need_fb = !strstr(prev_pp, "node.dont-fallback");
        if (need_rec || need_fb) {
            size_t cap = strlen(prev_pp) + 64;
            char *merged = (char *)malloc(cap);
            if (merged) {
                snprintf(merged, cap, "%s%s%s", prev_pp,
                         need_rec ? " node.dont-reconnect=true" : "",
                         need_fb ? " node.dont-fallback=true" : "");
                setenv("PULSE_PROP", merged, 1);
                free(merged);
            }
        }
    } else {
        setenv("PULSE_PROP", "node.dont-reconnect=true node.dont-fallback=true", 1);
    }
    if (!getenv("PIPEWIRE_LATENCY")) setenv("PIPEWIRE_LATENCY", low_latency ? "128/48000" : "256/48000", 0);
#endif

    N3k0SessionConfig scfg;
    memset(&scfg, 0, sizeof(scfg));
    scfg.in_dev = in_dev;
    scfg.out_dev = out_dev;
    scfg.mon_dev = mon_dev;
    scfg.low_latency = low_latency;
    scfg.echo_cancel = echo_cancel;
    scfg.f0_init = f0_init;
    scfg.timbre_init = timbre_init;
    scfg.h12_init = h12_init;
    scfg.conf_init = conf_init;
    scfg.initial_params = init_p;
    scfg.rvc_voice = rvc_voice;
    scfg.rvc_voice2 = rvc_voice2;
    scfg.rvc_vec = rvc_vec;
    scfg.rvc_fcpe = rvc_fcpe;
    scfg.rvc_index = rvc_index;
    scfg.meanvc_dir = meanvc_dir;
    scfg.meanvc_ref = meanvc_ref;
    scfg.meanvc_ref2 = meanvc_ref2;
    scfg.pcnsf_model = pcnsf_model;
    scfg.seedvc_dir = seedvc_dir;
    scfg.seedvc_ref = seedvc_ref;
    scfg.on_event = cli_session_event;
    scfg.on_meter = cli_session_meter;

#ifndef _WIN32
    /* Block SIGINT/SIGTERM BEFORE spawning any engine/audio/stdin threads so every child
     * thread inherits the blocked mask and signals deliver strictly on the main thread
     * during n3k0_session_run() (never racing n3k0_session_destroy()). */
    sigset_t stop_sigmask;
    sigemptyset(&stop_sigmask);
    sigaddset(&stop_sigmask, SIGINT);
    sigaddset(&stop_sigmask, SIGTERM);
    pthread_sigmask(SIG_BLOCK, &stop_sigmask, NULL);
    signal(SIGPIPE, SIG_IGN);
#endif

    N3k0Session *sess = n3k0_session_create(&scfg);
    if (!sess) {
        fprintf(stderr, "ERROR cannot initialise DSP engine\n");
        if (f0dump) fclose(f0dump);
        return 4;
    }
    __atomic_store_n(&g_cli_sig_sess, sess, __ATOMIC_RELEASE);

#ifdef _WIN32
    signal(SIGINT, handle_sig);
    signal(SIGTERM, handle_sig);
#else
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = handle_sig;
    sigaction(SIGINT, &sa, NULL);
    sigaction(SIGTERM, &sa, NULL);
#endif

    pthread_t th_in;
    int th_in_ok = (pthread_create(&th_in, NULL, stdin_thread, sess) == 0);
#ifndef _WIN32
    pthread_sigmask(SIG_UNBLOCK, &stop_sigmask, NULL);
#endif
    int rc = n3k0_session_run(sess);
#ifndef _WIN32
    /* Re-block before teardown so handle_sig cannot run concurrently with destroy */
    pthread_sigmask(SIG_BLOCK, &stop_sigmask, NULL);
#endif
    n3k0_session_request_stop(sess);
    if (th_in_ok) pthread_join(th_in, NULL);
    __atomic_store_n(&g_cli_sig_sess, NULL, __ATOMIC_SEQ_CST);
    signal(SIGINT, SIG_DFL);
    signal(SIGTERM, SIG_DFL);
#ifdef _WIN32
    while (__atomic_load_n(&g_cli_sig_inflight, __ATOMIC_ACQUIRE) != 0) Sleep(1);
#endif
    n3k0_session_destroy(sess);
    if (f0dump) fclose(f0dump);
    return rc;
}

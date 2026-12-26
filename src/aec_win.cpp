#include "aec_win.h"

#include <cmath>
#include <cstring>

#include "modules/audio_processing/include/audio_processing.h"

namespace {
constexpr int kRingCap = 8192;
constexpr int kRingMask = kRingCap - 1;

struct FlatRing {
    float buf[kRingCap];
    int rpos = 0;
    int count = 0;

    void clear() { rpos = 0; count = 0; }
    void push(float v) {
        if (count >= kRingCap) {
            rpos = (rpos + 1) & kRingMask;
            count--;
        }
        buf[(rpos + count) & kRingMask] = v;
        count++;
    }
    float pop() {
        if (count <= 0) return 0.0f;
        float v = buf[rpos];
        rpos = (rpos + 1) & kRingMask;
        count--;
        return v;
    }
};
} // namespace

struct AecState {
    rtc::scoped_refptr<webrtc::AudioProcessing> apm;
    int sr = 48000;
    int frame = 480; /* 10 ms at 48 kHz */
    int delay_ms = 20;
    FlatRing ref_ring;
    FlatRing cap_in;
    FlatRing cap_out;
    float tmp_in[480];
    float tmp_out[480];
};

extern "C" AecState *aec_new(int sample_rate) {
    try {
        if (sample_rate != 16000 && sample_rate != 32000 && sample_rate != 48000) return nullptr;
        auto apm = webrtc::AudioProcessingBuilder().Create();
        if (!apm) return nullptr;
        webrtc::AudioProcessing::Config cfg;
        cfg.echo_canceller.enabled = true;
        cfg.echo_canceller.mobile_mode = false;
        cfg.high_pass_filter.enabled = false;
        cfg.gain_controller1.enabled = false;
        cfg.gain_controller2.enabled = false;
        cfg.noise_suppression.enabled = false;
        apm->ApplyConfig(cfg);
        auto *s = new AecState();
        s->apm = apm;
        s->sr = sample_rate;
        s->frame = sample_rate / 100;
        /* prefill 1 frame of latency so every call returns processed samples without underflow */
        for (int i = 0; i < s->frame; i++) s->cap_out.push(0.0f);
        return s;
    } catch (...) {
        return nullptr;
    }
}

extern "C" void aec_free(AecState *s) {
    try {
        delete s;
    } catch (...) {
    }
}

extern "C" void aec_set_delay_ms(AecState *s, int delay_ms) {
    if (!s) return;
    if (delay_ms < 0) delay_ms = 0;
    if (delay_ms > 250) delay_ms = 250;
    s->delay_ms = delay_ms;
}

extern "C" void aec_render(AecState *s, const float *mono, int n) {
    if (!s || !s->apm || !mono || n <= 0) return;
    try {
        for (int i = 0; i < n; i++) {
            float v = std::isfinite(mono[i]) ? mono[i] : 0.0f;
            s->ref_ring.push(v);
        }
        webrtc::StreamConfig sc(s->sr, 1);
        while (s->ref_ring.count >= s->frame) {
            for (int i = 0; i < s->frame; i++) s->tmp_in[i] = s->ref_ring.pop();
            const float *src[1] = {s->tmp_in};
            float *dst[1] = {s->tmp_out};
            s->apm->ProcessReverseStream(src, sc, sc, dst);
        }
    } catch (...) {
    }
}

extern "C" void aec_process(AecState *s, float *mono, int n) {
    if (!s || !s->apm || !mono || n <= 0) return;
    try {
        for (int i = 0; i < n; i++) {
            float v = std::isfinite(mono[i]) ? mono[i] : 0.0f;
            s->cap_in.push(v);
        }
        webrtc::StreamConfig sc(s->sr, 1);
        while (s->cap_in.count >= s->frame) {
            for (int i = 0; i < s->frame; i++) s->tmp_in[i] = s->cap_in.pop();
            const float *src[1] = {s->tmp_in};
            float *dst[1] = {s->tmp_out};
            s->apm->set_stream_delay_ms(s->delay_ms);
            if (s->apm->ProcessStream(src, sc, sc, dst) != 0) {
                std::memcpy(s->tmp_out, s->tmp_in, sizeof(float) * static_cast<size_t>(s->frame));
            }
            for (int i = 0; i < s->frame; i++) {
                float out = std::isfinite(s->tmp_out[i]) ? s->tmp_out[i] : 0.0f;
                s->cap_out.push(out);
            }
        }
        for (int i = 0; i < n; i++) mono[i] = s->cap_out.pop();
    } catch (...) {
    }
}

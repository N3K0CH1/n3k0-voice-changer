#include "aec_win.h"

#include <cstring>
#include <deque>
#include <vector>

#include "modules/audio_processing/include/audio_processing.h"

struct AecState {
    rtc::scoped_refptr<webrtc::AudioProcessing> apm;
    int sr = 48000;
    int frame = 480; /* 10 ms at 48 kHz */
    std::vector<float> ref_buf;
    std::vector<float> cap_in;
    std::deque<float> cap_out;
    std::vector<float> tmp_out;
};

extern "C" AecState *aec_new(int sample_rate) {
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
    s->tmp_out.resize(s->frame);
    /* prefill 1 frame of latency so every 512-sample block returns 512 processed samples */
    s->cap_out.assign(s->frame, 0.0f);
    return s;
}

extern "C" void aec_free(AecState *s) { delete s; }

extern "C" void aec_render(AecState *s, const float *mono, int n) {
    if (!s || !s->apm || n <= 0) return;
    s->ref_buf.insert(s->ref_buf.end(), mono, mono + n);
    webrtc::StreamConfig sc(s->sr, 1);
    int off = 0;
    while ((int)s->ref_buf.size() - off >= s->frame) {
        const float *src[1] = {s->ref_buf.data() + off};
        float *dst[1] = {s->tmp_out.data()};
        s->apm->ProcessReverseStream(src, sc, sc, dst);
        off += s->frame;
    }
    if (off > 0) s->ref_buf.erase(s->ref_buf.begin(), s->ref_buf.begin() + off);
    /* keep latency bounded if loopback drifts ahead */
    if ((int)s->ref_buf.size() > s->frame * 4) s->ref_buf.clear();
}

extern "C" void aec_process(AecState *s, float *mono, int n) {
    if (!s || !s->apm || n <= 0) return;
    s->cap_in.insert(s->cap_in.end(), mono, mono + n);
    webrtc::StreamConfig sc(s->sr, 1);
    int off = 0;
    while ((int)s->cap_in.size() - off >= s->frame) {
        float *ptr = s->cap_in.data() + off;
        const float *src[1] = {ptr};
        float *dst[1] = {s->tmp_out.data()};
        s->apm->set_stream_delay_ms(20);
        s->apm->ProcessStream(src, sc, sc, dst);
        for (int i = 0; i < s->frame; i++) s->cap_out.push_back(s->tmp_out[i]);
        off += s->frame;
    }
    if (off > 0) s->cap_in.erase(s->cap_in.begin(), s->cap_in.begin() + off);
    for (int i = 0; i < n; i++) {
        if (!s->cap_out.empty()) {
            mono[i] = s->cap_out.front();
            s->cap_out.pop_front();
        } else {
            mono[i] = 0.0f;
        }
    }
}

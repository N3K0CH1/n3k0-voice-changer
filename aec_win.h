#ifndef N3K0_AEC_WIN_H
#define N3K0_AEC_WIN_H

#ifdef __cplusplus
extern "C" {
#endif

typedef struct AecState AecState;

AecState *aec_new(int sample_rate);
void aec_free(AecState *s);
void aec_set_delay_ms(AecState *s, int delay_ms);
void aec_render(AecState *s, const float *mono, int n);
void aec_process(AecState *s, float *mono, int n);

#ifdef __cplusplus
}
#endif

#endif

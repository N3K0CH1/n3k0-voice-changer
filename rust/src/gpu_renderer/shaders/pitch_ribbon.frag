in vec2 v_uv;
out vec4 fragColor;

uniform float u_time;
uniform float u_dark;
uniform float u_mode;
uniform float u_hc;
uniform float u_record;
uniform float u_error;
uniform float u_target;
uniform float u_corr_lo;
uniform float u_corr_hi;
uniform float u_aspect;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform vec3 u_cc;
uniform float u_samples[60];
uniform float u_in_samples[60];

float invSmooth(float lo, float hi, float x) { return 1.0 - smoothstep(lo, hi, x); }

float sampleCubicOut(float x, out float mask) {
    float idx = clamp(x, 0.0, 1.0) * 59.0;
    int i1 = int(floor(idx));
    int i2 = min(i1 + 1, 59);
    float y1 = u_samples[i1];
    float y2 = u_samples[i2];
    if (y1 <= 0.008 || y2 <= 0.008) {
        mask = 0.0;
        return 0.0;
    }
    int i0 = max(i1 - 1, 0);
    int i3 = min(i1 + 2, 59);
    float y0 = u_samples[i0] > 0.008 ? u_samples[i0] : y1;
    float y3 = u_samples[i3] > 0.008 ? u_samples[i3] : y2;
    float t = fract(idx);
    float fadeL = (i1 > 0 && u_samples[i0] <= 0.008) ? smoothstep(0.0, 0.45, t) : 1.0;
    float fadeR = (i2 < 59 && u_samples[i3] <= 0.008) ? invSmooth(0.55, 1.0, t) : 1.0;
    mask = fadeL * fadeR;
    float t2 = t * t, t3 = t2 * t;
    return clamp(0.5 * ((2.0 * y1) + (-y0 + y2) * t + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2 + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3), 0.0, 1.0);
}

float sampleCubicIn(float x, out float mask) {
    float idx = clamp(x, 0.0, 1.0) * 59.0;
    int i1 = int(floor(idx));
    int i2 = min(i1 + 1, 59);
    float y1 = u_in_samples[i1];
    float y2 = u_in_samples[i2];
    if (y1 <= 0.008 || y2 <= 0.008) {
        mask = 0.0;
        return 0.0;
    }
    int i0 = max(i1 - 1, 0);
    int i3 = min(i1 + 2, 59);
    float y0 = u_in_samples[i0] > 0.008 ? u_in_samples[i0] : y1;
    float y3 = u_in_samples[i3] > 0.008 ? u_in_samples[i3] : y2;
    float t = fract(idx);
    float fadeL = (i1 > 0 && u_in_samples[i0] <= 0.008) ? smoothstep(0.0, 0.45, t) : 1.0;
    float fadeR = (i2 < 59 && u_in_samples[i3] <= 0.008) ? invSmooth(0.55, 1.0, t) : 1.0;
    mask = fadeL * fadeR;
    float t2 = t * t, t3 = t2 * t;
    return clamp(0.5 * ((2.0 * y1) + (-y0 + y2) * t + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2 + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3), 0.0, 1.0);
}

vec4 overW(vec4 dst, vec3 rgb, float a) {
    a = clamp(a, 0.0, 1.0);
    return vec4(rgb * a + dst.rgb * (1.0 - a), a + dst.a * (1.0 - a));
}

void main() {
    vec2 uv = v_uv;
    float padX = 0.026;
    float padBot = 0.08;
    float padTop = 0.12;
    float plotH = 1.0 - padBot - padTop;
    vec4 acc = vec4(0.0);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
    bool isHc = u_hc > 0.5;

    vec3 cA = u_ca;
    vec3 cB = u_cb;
    vec3 cC = u_cc;
    if (isHc) {
        cB = u_ca;
        cC = u_ca;
    }
    vec3 gold = isHc
        ? mix(vec3(0.443, 0.247, 0.071), vec3(0.992, 0.878, 0.278), dMix)
        : mix(vec3(0.541, 0.337, 0.000), vec3(0.961, 0.725, 0.259), dMix);

    // Subtle target corridor band (gilded softly in Champagne Gold during Coach streaks!)
    float cLoY = padBot + plotH * clamp(u_corr_lo, 0.02, 0.95);
    float cHiY = padBot + plotH * clamp(u_corr_hi, 0.05, 0.98);
    if (uv.y >= cLoY && uv.y <= cHiY && uv.x >= padX && uv.x <= 1.0 - padX) {
        vec3 bandCol = u_record > 0.05 ? gold : mix(cB, cC, 0.5);
        acc = overW(acc, bandCol, mix(0.065, 0.085, dMix) * (isHc ? 0.45 : (1.0 + u_record * 0.5)));
    }

    // Subtle instrument gridlines
    for (int g = 1; g <= 3; g++) {
        float gy = padBot + plotH * (float(g) * 0.25);
        float dash = step(0.45, fract(uv.x * 48.0));
        float line = invSmooth(0.001, 0.008, abs(uv.y - gy)) * dash;
        vec3 gCol = mix(vec3(0.24, 0.28, 0.38), vec3(0.85, 0.90, 1.0), dMix);
        acc = overW(acc, gCol, line * mix(0.09, 0.07, dMix));
    }

    // Dashed target pitch line
    if (u_target > 0.04) {
        float ty = padBot + plotH * clamp(u_target, 0.05, 0.96);
        float dash = step(0.42, fract(uv.x * 64.0));
        float tline = invSmooth(0.0015, 0.010, abs(uv.y - ty)) * dash;
        vec3 tCol = isHc ? gold : mix(vec3(0.71, 0.33, 0.04), gold, dMix);
        acc = overW(acc, tCol, tline * (u_record > 0.05 ? 0.75 : (isHc ? 0.85 : 0.42)));
    }

    float sx = clamp((uv.x - padX) / (1.0 - padX * 2.0), 0.0, 1.0);
    // Strict plot-span mask so strokes & halos terminate cleanly at the comet beacon (no right-edge stub!)
    float xMask = smoothstep(padX - 0.006, padX + 0.004, uv.x)
                * invSmooth(1.0 - padX - 0.004, 1.0 - padX + 0.006, uv.x);

    // Subtle input voice trace underneath (matches Pitch Monitor: cyan/blue input vs yellow/magenta output in HC)
    float inMask = 0.0;
    float inVal = sampleCubicIn(sx, inMask);
    if (inMask > 0.01 && xMask > 0.001) {
        float inY = padBot + inVal * plotH;
        float dyIn = abs(uv.y - inY);
        float inLine = invSmooth(0.003, 0.016, dyIn) * inMask * xMask;
        vec3 inCol = isHc ? u_ca : mix(vec3(0.03, 0.45, 0.68), vec3(0.22, 0.74, 0.97), dMix);
        if (u_mode > 0.5 && !isHc) inCol = mix(vec3(0.71, 0.33, 0.04), vec3(0.96, 0.62, 0.04), dMix);
        acc = overW(acc, inCol, inLine * (isHc ? 0.90 : mix(0.45, 0.52, dMix)));
    }

    // Main glowing transformed voice pitch ribbon (gracefully masks unvoiced silences with zero vertical legs!)
    float voicedMask = 0.0;
    float curveVal = sampleCubicOut(sx, voicedMask);
    float curveY = padBot + curveVal * plotH;
    vec3 strokeCol = isHc
        ? u_cb
        : (sx < 0.55 ? mix(cA, cB, sx / 0.55) : mix(cB, cC, (sx - 0.55) / 0.45));
    if (u_error > 0.01 && u_record <= 0.05 && !isHc) strokeCol = mix(strokeCol, vec3(0.961, 0.263, 0.380), u_error * 0.68);
    if (u_record > 0.05 && !isHc) strokeCol = mix(strokeCol, gold, u_record * 0.88);

    if (voicedMask > 0.01 && !isHc && uv.y >= padBot && uv.y <= curveY && uv.x >= padX && uv.x <= 1.0 - padX) {
        float vGrad = smoothstep(padBot, max(curveY, padBot + 0.001), uv.y);
        float shimmer = 0.88 + 0.12 * sin(uv.x * 16.0 - u_time * 3.5);
        float fillA = pow(max(vGrad, 0.0), 1.55) * mix(0.18, 0.36, dMix) * shimmer * voicedMask;
        acc = overW(acc, strokeCol, fillA);
    }

    float dy = abs(uv.y - curveY);
    float halo = isHc ? 0.0 : (exp(-dy * dy * 360.0) * mix(0.22, 0.50, dMix) * voicedMask * xMask);
    float line = invSmooth(0.006, isHc ? 0.032 : 0.028, dy) * voicedMask * xMask;
    vec4 haloDark = vec4(acc.rgb + strokeCol * halo, max(acc.a, halo * 0.85));
    vec4 haloLight = overW(acc, strokeCol, halo * 0.72);
    acc = mix(haloLight, haloDark, dMix);
    acc = overW(acc, isHc ? strokeCol : mix(strokeCol, vec3(1.0), mix(0.06, 0.30, dMix)), line);

    // Glowing comet beacon at current live sample (aspect-corrected circular dot, clear of right edgeFade)
    if (u_samples[59] > 0.008) {
        vec2 tip = vec2(1.0 - padX, padBot + u_samples[59] * plotH);
        float aspect = u_aspect > 0.5 ? u_aspect : 5.8;
        vec2 dTip = (uv - tip) * vec2(aspect, 1.0);
        float rTip = length(dTip);
        float tipHalo = isHc ? 0.0 : (exp(-rTip * rTip * 18.0) * mix(0.36, 0.78, dMix));
        float tipDot = invSmooth(0.022, 0.058, rTip);
        vec3 tipCol = u_record > 0.05 ? gold : mix(cC, vec3(0.988, 0.320, 0.420), u_error * 0.72);
        vec4 tipDark = vec4(acc.rgb + tipCol * tipHalo, max(acc.a, tipHalo * 0.74));
        vec4 tipLight = overW(acc, tipCol, tipHalo * 0.70);
        acc = mix(tipLight, tipDark, dMix);
        acc = overW(acc, isHc ? u_cb : mix(tipCol, vec3(1.0), mix(0.10, 0.48, dMix)), tipDot);
    }

    float edgeFade = smoothstep(0.0, 0.16, uv.x) * invSmooth(0.990, 1.0, uv.x);
    float outA = clamp(acc.a * edgeFade, 0.0, 1.0);
    vec3 safeZeroRgb = mix(vec3(0.965, 0.957, 0.933), vec3(0.035, 0.042, 0.064), dMix);
    vec3 outRgb = acc.a > 0.0005 ? clamp(acc.rgb / acc.a, 0.0, 1.0) : safeZeroRgb;
    fragColor = vec4(outRgb, outA);
}

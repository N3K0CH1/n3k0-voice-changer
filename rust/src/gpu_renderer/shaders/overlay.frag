in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_res;
uniform float u_time;
uniform float u_dark;
uniform float u_warp_p;
uniform vec2 u_warp_from;
uniform vec2 u_warp_to;
uniform vec3 u_warp_rgb;
uniform float u_sup_p;
uniform vec2 u_sup_from;
uniform vec2 u_sup_to;
uniform vec3 u_sup_rgb;
uniform float u_rec_p;
uniform vec2 u_rec_origin;
uniform float u_port_p;
uniform vec2 u_port_origin;
uniform float u_drag;
uniform vec2 u_cursor;

float sq(float x) { return x * x; }
float invSmooth(float lo, float hi, float x) { return 1.0 - smoothstep(lo, hi, x); }

vec2 quadBezier(vec2 a, vec2 c, vec2 b, float t) {
    float u = 1.0 - t;
    return u * u * a + 2.0 * u * t * c + t * t * b;
}

float hash11(float n) { return fract(sin(n * 127.1) * 43758.5453123); }

vec4 overlayAccum(vec4 acc, vec3 darkRgb, vec3 lightRgb, float a, float dMix) {
    a = clamp(a, 0.0, 1.0);
    vec4 darkOut = vec4(acc.rgb + darkRgb * a, max(acc.a, a * 0.92));
    vec4 lightOut = vec4(lightRgb * a + acc.rgb * (1.0 - a), a + acc.a * (1.0 - a));
    return mix(lightOut, darkOut, dMix);
}

void main() {
    vec2 uv = vec2(v_uv.x, 1.0 - v_uv.y);
    float aspect = u_res.x / max(u_res.y, 1.0);
    vec2 asp = vec2(aspect, 1.0);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
    vec4 acc = vec4(0.0);

    if (u_warp_p >= 0.0 && u_warp_p <= 1.0) {
        float t = u_warp_p;
        vec2 ctrl = mix(u_warp_from, u_warp_to, 0.5) + vec2(0.06, -0.05);
        vec3 warpLight = clamp(u_warp_rgb * 0.62, 0.0, 1.0);
        for (int s = 0; s < 10; s++) {
            float st = clamp(t - float(s) * 0.022, 0.0, 1.0);
            vec2 pt = quadBezier(u_warp_from, ctrl, u_warp_to, st);
            float d = length((uv - pt) * asp);
            float w = (1.0 - float(s) / 10.0) * (1.0 - smoothstep(0.82, 1.0, t));
            float rad = 0.012 * (0.4 + 0.6 * w);
            acc = overlayAccum(acc, mix(u_warp_rgb, vec3(1.0), 0.55 * w), mix(warpLight, vec3(0.04, 0.28, 0.56), 0.35 * w), exp(-d * d / (rad * rad)) * w * 0.88, dMix);
        }
    }

    if (u_sup_p >= 0.0 && u_sup_p <= 1.0) {
        float t = u_sup_p;
        float invE = max(-2.0 * t + 2.0, 0.0);
        float et = t < 0.5 ? 4.0 * t * t * t : 1.0 - (invE * invE * invE) * 0.5;
        vec2 ctrl = vec2(mix(u_sup_from.x, u_sup_to.x, 0.45), min(u_sup_from.y, u_sup_to.y) - 0.18);
        float fadeEnd = 1.0 - smoothstep(0.86, 1.0, t);
        vec3 orchidDark = vec3(0.910, 0.475, 0.976);
        vec3 orchidLight = vec3(0.620, 0.110, 0.720);
        vec3 supLight = clamp(u_sup_rgb * 0.64, 0.0, 1.0);
        for (int s = 0; s < 18; s++) {
            float frac = float(s) / 18.0;
            float st = clamp(et - frac * 0.24, 0.0, 1.0);
            vec2 pt = quadBezier(u_sup_from, ctrl, u_sup_to, st);
            float d = length((uv - pt) * asp);
            float decay = pow(max(1.0 - frac, 0.0), 1.45);
            float rad = 0.015 * (0.28 + 0.72 * decay);
            acc = overlayAccum(acc, mix(mix(u_sup_rgb, orchidDark, frac * 0.85), vec3(1.0), 0.68 * decay), mix(supLight, orchidLight, frac * 0.85), exp(-d * d / (rad * rad)) * decay * fadeEnd * 0.92, dMix);
        }
        vec2 headPt = quadBezier(u_sup_from, ctrl, u_sup_to, et);
        vec2 hd = (uv - headPt) * asp;
        float headCore = exp(-dot(hd, hd) / 0.00014) * fadeEnd;
        float flare = (exp(-abs(hd.y) / 0.0024) * exp(-abs(hd.x) / 0.055) + exp(-abs(hd.x) / 0.0024) * exp(-abs(hd.y) / 0.055)) * 0.95 * fadeEnd;
        acc = overlayAccum(acc, vec3(0.94, 0.99, 1.0), mix(supLight, vec3(0.06, 0.16, 0.44), 0.45), clamp(headCore + flare * 0.85, 0.0, 1.0), dMix);
    }

    if (u_rec_p >= 0.0 && u_rec_p <= 1.0) {
        float t = u_rec_p;
        vec3 goldDark = vec3(0.961, 0.725, 0.259);
        vec3 goldHiDark = vec3(1.0, 0.955, 0.76);
        vec3 goldLight = vec3(0.745, 0.470, 0.045);
        vec3 goldHiLight = vec3(0.880, 0.590, 0.085);
        float d = length((uv - u_rec_origin) * asp);
        float fade = pow(max(1.0 - t, 0.0), 1.15);
        float edgeV = smoothstep(0.0, 0.04, uv.x) * invSmooth(0.96, 1.0, uv.x) * smoothstep(0.0, 0.04, uv.y) * invSmooth(0.96, 1.0, uv.y);
        float ringR = 0.06 + t * 0.78;
        float shockMain = exp(-sq((d - ringR) * 84.0)) * fade * edgeV;
        float shockInner = exp(-sq((d - ringR * 0.84) * 125.0)) * fade * 0.45 * edgeV;
        float shockGlow = exp(-sq((d - ringR) * 28.0)) * fade * 0.14 * edgeV;
        acc = overlayAccum(acc, goldDark, goldLight, shockGlow, dMix);
        acc = overlayAccum(acc, goldHiDark, goldHiLight, clamp(shockMain * 0.92 + shockInner * 0.65, 0.0, 1.0), dMix);
        for (int i = 0; i < 32; i++) {
            float fi = float(i);
            float ang = (fi / 32.0) * 6.2831853 + hash11(fi) * 0.28;
            float spd = 0.12 + hash11(fi + 13.7) * 0.30;
            vec2 pos = u_rec_origin + (vec2(cos(ang), sin(ang)) * spd * (1.0 - pow(max(1.0 - t, 0.0), 2.1)) + vec2(0.0, t * t * 0.045)) / asp;
            vec2 sd = (uv - pos) * asp;
            float sFade = 1.0 - smoothstep(0.50, 1.0, t);
            float pr = 0.0038 * (1.0 - t * 0.55);
            float spark = exp(-dot(sd, sd) / max(pr * pr, 0.000004)) * sFade;
            float glint = (exp(-abs(sd.y) / 0.0012) * exp(-abs(sd.x) / 0.014) + exp(-abs(sd.x) / 0.0012) * exp(-abs(sd.y) / 0.014)) * 0.55 * sFade;
            bool isHi = mod(fi, 3.0) < 1.0;
            acc = overlayAccum(acc, isHi ? goldHiDark : goldDark, isHi ? goldHiLight : goldLight, clamp(spark * 0.96 + glint * 0.85, 0.0, 1.0), dMix);
        }
    }

    if (u_port_p >= 0.0 && u_port_p <= 1.0) {
        float t = u_port_p;
        float d = length((uv - u_port_origin) * asp);
        float ring = exp(-sq((d - t * 0.52) * 34.0)) * (1.0 - t);
        acc = overlayAccum(acc, mix(vec3(0.545, 0.361, 0.965), vec3(0.133, 0.827, 0.933), t), mix(vec3(0.427, 0.157, 0.851), vec3(0.012, 0.412, 0.631), t), ring * 0.84, dMix);
    }

    if (u_drag > 0.02) {
        for (int i = 0; i < 16; i++) {
            float fi = float(i);
            float ang = (fi / 16.0) * 6.2831853 + u_time * 0.7;
            float pull = fract(u_time * 0.6 + fi * 0.17);
            vec2 pos = u_cursor + vec2(cos(ang), sin(ang)) * mix(0.28, 0.02, pull) / asp;
            float pd = length((uv - pos) * asp);
            acc = overlayAccum(acc, vec3(0.545, 0.361, 0.965), vec3(0.427, 0.157, 0.851), exp(-pd * pd / 0.00008) * u_drag * sin(pull * 3.14159) * 0.82, dMix);
        }
    }

    fragColor = vec4(clamp(acc.rgb, 0.0, 1.0), clamp(acc.a, 0.0, 1.0));
}

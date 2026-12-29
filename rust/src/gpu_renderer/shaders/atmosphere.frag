in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_res;
uniform float u_time;
uniform float u_atmo_phase;
uniform float u_energy;
uniform float u_dark;
uniform float u_record;
uniform float u_frost;
uniform float u_focus;
uniform float u_error;
uniform vec2 u_orb_center;
uniform vec2 u_parallax;
uniform vec2 u_mouse;
uniform float u_glow;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform vec3 u_cc;

float sq(float x) { return x * x; }

float hash21(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

float vnoise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    vec2 u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i + vec2(0.0, 0.0)), hash21(i + vec2(1.0, 0.0)), u.x),
        mix(hash21(i + vec2(0.0, 1.0)), hash21(i + vec2(1.0, 1.0)), u.x),
        u.y
    );
}

float fbm(vec2 p) {
    float v = 0.0;
    float a = 0.5;
    mat2 rot = mat2(0.80, -0.60, 0.60, 0.80);
    for (int i = 0; i < 4; i++) {
        v += a * vnoise(p);
        p = rot * p * 2.02 + vec2(1.7, 9.2);
        a *= 0.5;
    }
    return v;
}

void main() {
    vec2 uv = v_uv;
    float aspect = u_res.x / max(u_res.y, 1.0);
    vec2 par = vec2(u_parallax.x, -u_parallax.y);
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0) + par * 0.012;
    float t = u_atmo_phase;

    vec3 cA = u_ca;
    vec3 cB = u_cb;
    vec3 cC = u_cc;
    if (u_error > 0.005) {
        cA = mix(cA, vec3(0.96, 0.24, 0.36), u_error * 0.64);
        cB = mix(cB, vec3(0.76, 0.11, 0.26), u_error * 0.68);
        cC = mix(cC, vec3(1.00, 0.42, 0.36), u_error * 0.56);
    }
    vec3 gold = vec3(0.961, 0.725, 0.259);

    vec2 q = vec2(fbm(p * 1.45 + vec2(t * 0.6, -t * 0.35)), fbm(p * 1.45 + vec2(-t * 0.45, t * 0.5) + 4.1));
    float warp = fbm(p * 1.9 + q * 1.65 + vec2(t * 0.25, -t * 0.2));
    float caustic = pow(clamp(1.0 - abs(warp * 2.0 - 1.0), 0.0, 1.0), 3.2);
    float ribbon2 = pow(clamp(1.0 - abs(fbm(p * 2.4 - q * 1.3 + t * 0.3) * 2.0 - 1.0), 0.0, 1.0), 4.0);

    vec2 pUi = (uv - 0.5) * vec2(aspect, 1.0);
    vec2 heroCenter = (vec2(u_orb_center.x, 1.0 - u_orb_center.y) - 0.5) * vec2(aspect, 1.0);
    float dHero = length(pUi - heroCenter);
    float heroPool = exp(-dHero * dHero * mix(2.2, 1.15, u_focus));
    float errVig = smoothstep(0.32, 1.05, length((uv - 0.5) * vec2(1.12, 1.0)));

    vec2 mp = (vec2(u_mouse.x, 1.0 - u_mouse.y) - 0.5) * vec2(aspect, 1.0);
    float mousePool = exp(-dot(p - mp, p - mp) * 4.5);

    float recWave = 0.0;
    if (u_record > 0.01) {
        float rr = (1.0 - u_record) * 1.45;
        recWave = exp(-sq((dHero - rr) * 8.5)) * u_record;
    }

    float grain = (hash21(gl_FragCoord.xy + fract(u_time) * 7.0) - 0.5);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));

    vec3 darkRes = vec3(0.0);
    if (dMix > 0.001) {
        vec3 bg = mix(vec3(0.031, 0.035, 0.051), vec3(0.051, 0.059, 0.086), smoothstep(0.0, 1.0, uv.y));
        float en = (0.28 + u_energy * 0.56 + u_focus * 0.35) * clamp(u_glow, 0.0, 1.5);
        vec3 causticTint = mix(cA, cB, clamp(q.x * 1.15, 0.0, 1.0));
        causticTint = mix(causticTint, cC, clamp(ribbon2 * (0.45 + u_energy * 0.35), 0.0, 0.85));
        if (u_frost > 0.01) {
            causticTint = mix(causticTint, vec3(0.55, 0.82, 0.98), u_frost * 0.72);
        }
        bg += causticTint * (caustic * 0.11 + ribbon2 * 0.072) * en * (0.44 + heroPool * 1.15);
        bg += mix(cA, cB, 0.55) * heroPool * (0.08 + u_energy * 0.085) * clamp(u_glow, 0.0, 1.4);
        bg += cA * mousePool * 0.026 * clamp(u_glow, 0.0, 1.4);
        bg += vec3(0.70, 0.78, 0.95) * exp(-sq((1.0 - uv.y) * 9.0)) * 0.024;
        bg += gold * (recWave * 0.36 + heroPool * u_record * 0.18);
        if (u_error > 0.005) {
            float errPulse = 0.85 + 0.15 * sin(u_time * 7.5);
            bg = mix(bg, vec3(0.095, 0.024, 0.038), u_error * 0.38);
            bg += vec3(0.94, 0.16, 0.28) * heroPool * (0.105 * errPulse) * u_error;
            bg += vec3(0.60, 0.06, 0.12) * errVig * 0.16 * u_error;
        }
        bg += vec3(grain * 0.015);
        darkRes = clamp(bg, 0.0, 1.0);
    }

    vec3 lightRes = vec3(0.0);
    if (dMix < 0.999) {
        vec3 paper = mix(vec3(0.945, 0.933, 0.902), vec3(0.976, 0.969, 0.951), smoothstep(0.0, 1.0, uv.y));
        float en = (0.30 + u_energy * 0.46 + u_focus * 0.25) * clamp(u_glow, 0.0, 1.5);
        vec3 paperWhite = vec3(0.975, 0.969, 0.952);
        vec3 washA = mix(paperWhite, cA, 0.28);
        vec3 washB = mix(paperWhite, cB, 0.24);
        vec3 washC = mix(paperWhite, cC, 0.22);
        float prismDiag = sin((p.x * 2.2 - p.y * 1.4) * 3.1 + q.x * 2.6 + t * 0.8) * 0.5 + 0.5;
        vec3 prismTint = mix(washA, mix(washB, washC, prismDiag), clamp(q.y, 0.0, 1.0));
        if (u_frost > 0.01) {
            prismTint = mix(prismTint, vec3(0.76, 0.90, 0.98), u_frost * 0.72);
        }
        float inkMask = (caustic * 0.24 + heroPool * 0.30 + ribbon2 * 0.12) * en;
        vec3 col = mix(paper, prismTint, clamp(inkMask * 0.72, 0.0, 0.42));
        col += vec3(1.0, 0.99, 0.96) * heroPool * 0.035;
        col = mix(col, vec3(0.995, 0.93, 0.72), clamp((recWave * 0.55 + heroPool * u_record * 0.22), 0.0, 0.45));
        if (u_error > 0.005) {
            float errPulse = 0.85 + 0.15 * sin(u_time * 7.5);
            col = mix(col, vec3(0.996, 0.902, 0.916), clamp((0.18 + heroPool * 0.24 * errPulse + errVig * 0.15) * u_error, 0.0, 0.38));
        }
        float fiber = (vnoise(gl_FragCoord.xy * 0.35) - 0.5) * 0.012 + grain * 0.008;
        col += vec3(fiber);
        lightRes = clamp(col, 0.0, 1.0);
    }

    fragColor = vec4(mix(lightRes, darkRes, dMix), 1.0);
}

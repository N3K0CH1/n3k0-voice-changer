in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_res;
uniform float u_aspect;
uniform float u_corner_frac;
uniform float u_time;
uniform float u_sky_neb_phase;
uniform float u_sky_sweep_phase;
uniform float u_sky_star_phase;
uniform float u_sky_pulse_phase;
uniform float u_dark;
uniform float u_hc;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform float u_energy;
uniform float u_record;
uniform float u_error;
uniform vec2 u_parallax;
uniform int u_star_count;
uniform vec4 u_star_pos[48];
uniform vec4 u_star_col[48];

float sq(float x) { return x * x; }
float invSmooth(float lo, float hi, float x) { return 1.0 - smoothstep(lo, hi, x); }
float safeAtan(vec2 v) { return dot(v, v) > 1e-10 ? atan(v.y, v.x) : 0.0; }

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
    mat2 r = mat2(0.80, -0.60, 0.60, 0.80);
    for (int i = 0; i < 4; i++) {
        v += a * vnoise(p);
        p = r * p * 2.06 + vec2(3.1, 7.4);
        a *= 0.5;
    }
    return v;
}

float sdSegment(vec2 p, vec2 a, vec2 b, out float segT) {
    vec2 pa = p - a, ba = b - a;
    segT = clamp(dot(pa, ba) / max(dot(ba, ba), 0.00001), 0.0, 1.0);
    return length(pa - ba * segT);
}

vec4 pinpointStars(vec2 uv, vec2 asp, float px, float scale, float density, float driftOffset, vec2 par, float time, float seed, float darkMix) {
    vec2 flow = vec2(driftOffset, sin(time * 0.22 + seed) * 0.008);
    vec2 p = (uv + flow + par) * asp * scale + seed * 7.1;
    vec2 id = floor(p);
    vec2 gv = fract(p) - 0.5;
    float rnd = hash21(id + seed * 13.7);
    if (rnd < density) return vec4(0.0);
    vec2 offs = (vec2(hash21(id + 31.1), hash21(id + 73.9)) - 0.5) * 0.68;
    vec2 dv = (gv - offs) / scale;
    float d = length(dv);
    float mag = fract(rnd * 97.3);
    float rDot = mix(0.60, 1.30, 1.0 - mag) * px;
    float core = invSmooth(max(0.0, rDot - 0.35 * px), rDot + 0.62 * px, d);
    float tightHalo = exp(-d * d / max(rDot * rDot * 4.2, 0.0000005)) * 0.16;
    float glint = 0.0;
    if (mag < 0.16) {
        float gLen = rDot * 4.2;
        glint = (exp(-abs(dv.y) / (0.65 * px)) * exp(-abs(dv.x) / gLen)
               + exp(-abs(dv.x) / (0.65 * px)) * exp(-abs(dv.y) / gLen)) * 0.42;
    }
    float tw = 0.60 + 0.40 * sin(time * (2.2 + mag * 4.0) + rnd * 180.0);
    float intensity = clamp((core + tightHalo + glint) * tw * (0.50 + 0.50 * (1.0 - mag)), 0.0, 1.0);
    vec3 darkTint = mix(vec3(0.78, 0.91, 1.0), vec3(1.0, 0.94, 0.82), fract(rnd * 43.1));
    vec3 lightTint = mix(vec3(0.20, 0.28, 0.54), vec3(0.56, 0.36, 0.12), fract(rnd * 43.1));
    return vec4(mix(lightTint, darkTint, darkMix), intensity);
}

vec2 liveStarPos(int i, vec4 sp, float aspect, float time, vec2 parallax, float errAmt) {
    if (u_hc > 0.5) return sp.xy;
    float fi = float(i);
    float spd = 0.78 + mod(fi, 5.0) * 0.14;
    vec2 orbit = vec2(sin(time * spd + fi * 1.93) * (0.012 / max(aspect, 1.0)), cos(time * (spd * 0.86) + fi * 2.41) * 0.012);
    vec2 tremor = errAmt > 0.01 ? vec2(sin(time * 17.0 + fi * 3.1) / max(aspect, 1.0), cos(time * 19.3 + fi * 2.7)) * 0.005 * errAmt : vec2(0.0);
    return sp.xy + orbit + tremor + parallax * vec2(0.008 / max(aspect, 1.0), 0.008);
}

void main() {
    vec2 uv = v_uv;
    float aspect = clamp(u_aspect, 1.5, 28.0);
    vec2 asp = vec2(aspect, 1.0);
    vec2 uvAsp = uv * asp;
    float px = 1.0 / max(u_res.y, 1.0);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
    bool isHc = u_hc > 0.5;

    vec3 nebA = u_ca;
    vec3 nebB = u_cb;
    vec3 gold = mix(vec3(0.541, 0.337, 0.000), vec3(0.961, 0.725, 0.259), dMix);
    vec3 goldHi = mix(vec3(0.706, 0.325, 0.035), vec3(1.0, 0.945, 0.72), dMix);
    vec3 errCol = vec3(0.96, 0.22, 0.36);

    if (u_error > 0.01) { nebA = mix(nebA, errCol, u_error * 0.70); nebB = mix(nebB, vec3(0.74, 0.10, 0.26), u_error * 0.75); }
    if (u_record > 0.02) { nebA = mix(nebA, gold, u_record * 0.80); nebB = mix(nebB, goldHi, u_record * 0.55); }

    vec2 par = vec2(u_parallax.x, -u_parallax.y);
    vec2 np = uv * vec2(aspect * 1.15, 2.25) + par * 0.04;
    float tNeb = u_sky_neb_phase;
    float n1 = fbm(np + vec2(tNeb, -tNeb * 0.32));
    float n2 = fbm(np * 2.1 - vec2(tNeb * 0.85, tNeb * 0.40) + n1 * 1.45);
    float wave = sin(uv.x * 5.2 - u_time * 0.48) * 0.065 + (n1 - 0.5) * 0.12;
    float band = exp(-sq((uv.y - (0.48 + uv.x * 0.12 + wave)) * 4.2));
    float ridge1 = pow(clamp(1.0 - abs(n2 * 2.0 - 1.0), 0.0, 1.0), 5.5) * band;
    float ridge2 = pow(clamp(1.0 - abs(fbm(np * 3.1 + vec2(tNeb * 0.6, n2 * 1.3)) * 2.0 - 1.0), 0.0, 1.0), 6.5) * band;
    float auroraGain = 0.90 + u_energy * 0.45 + u_record * 0.45;

    vec3 bgDark = u_hc > 0.5
        ? vec3(0.0)
        : mix(vec3(0.016, 0.021, 0.042), vec3(0.032, 0.040, 0.074), smoothstep(0.0, 1.0, uv.y));
    if (u_hc < 0.5) {
        vec3 nebTint = mix(nebA, nebB, clamp(uv.x * 0.85 + n1 * 0.25, 0.0, 1.0));
        bgDark += nebTint * (band * 0.055 + ridge1 * 0.16 + ridge2 * 0.12) * auroraGain;
    }
    vec3 bgLight = u_hc > 0.5
        ? vec3(1.0)
        : mix(vec3(0.950, 0.940, 0.914), vec3(0.984, 0.978, 0.962), smoothstep(0.0, 1.0, uv.y));
    if (u_hc < 0.5) {
        vec3 lightNeb = mix(vec3(0.86, 0.88, 0.96), mix(nebA, nebB, uv.x) * 0.42 + 0.58, 0.50);
        bgLight = mix(bgLight, lightNeb, clamp((band * 0.12 + ridge1 * 0.22 + ridge2 * 0.16) * auroraGain, 0.0, 0.42));
    }
    vec3 col = mix(bgLight, bgDark, dMix);

    // 1px Observatory coordinate reticle + counter-rotating astrolabe rings + hairline sweep
    vec2 cc = (uv - vec2(0.5, 0.52)) * asp;
    float cr = length(cc);
    vec3 gridCol = mix(vec3(0.24, 0.30, 0.46), vec3(0.68, 0.82, 1.0), dMix);
    if (u_record > 0.05) gridCol = mix(gridCol, gold, u_record * 0.75);

    if (u_hc < 0.5) {
        float cell = 0.28;
        vec2 gMod = abs(fract((uvAsp - vec2(aspect * 0.5, 0.52)) / cell + 0.5) - 0.5) * cell;
        float chartLines = max(invSmooth(0.15 * px, 0.95 * px, gMod.x), invSmooth(0.15 * px, 0.95 * px, gMod.y));
        float crossTick = invSmooth(0.15 * px, 0.95 * px, gMod.x) * invSmooth(3.0 * px, 5.0 * px, gMod.y)
                        + invSmooth(0.15 * px, 0.95 * px, gMod.y) * invSmooth(3.0 * px, 5.0 * px, gMod.x);
        col = mix(col, gridCol, clamp(chartLines * 0.045 + crossTick * 0.11, 0.0, 0.22));
    }

    if (u_hc < 0.5) {
        float ring1 = invSmooth(0.15 * px, 1.05 * px, abs(cr - 0.35));
        float ring2 = invSmooth(0.15 * px, 1.05 * px, abs(cr - 0.72));
        float ring3 = invSmooth(0.15 * px, 1.05 * px, abs(cr - 1.16));
        float cAng = safeAtan(cc);
        float rotA = cAng - u_time * 0.14;
        float rotB = cAng + u_time * 0.10;
        float tickPhaseA = abs(fract(rotA * 60.0 / 6.2831853 + 0.5) - 0.5) / 60.0 * 6.2831853 * cr;
        float tickPhaseB = abs(fract(rotB * 72.0 / 6.2831853 + 0.5) - 0.5) / 72.0 * 6.2831853 * cr;
        float tickMask = invSmooth(0.15 * px, 0.95 * px, tickPhaseA) * invSmooth(0.004, 0.022, abs(cr - 0.72))
                       + invSmooth(0.15 * px, 0.95 * px, tickPhaseB) * invSmooth(0.004, 0.022, abs(cr - 1.16));
        col = mix(col, gridCol, clamp((ring1 * 0.55 + ring2 * 0.85 + ring3 * 0.60 + tickMask * 0.95) * 0.15, 0.0, 0.36));

        float sweepAng = fract(cAng / 6.2831853 - u_sky_sweep_phase);
        float beam = pow(clamp(1.0 - sweepAng * 5.6, 0.0, 1.0), 2.8) * invSmooth(0.08, 1.26, cr);
        float leadDist = min(sweepAng, 1.0 - sweepAng) * 6.2831853 * cr;
        float leadLine = invSmooth(0.15 * px, 1.35 * px, leadDist) * invSmooth(0.06, 1.20, cr);
        vec3 sweepCol = u_record > 0.05 ? goldHi : nebA;
        col = mix(mix(col, sweepCol, clamp(beam * 0.09 + leadLine * 0.32, 0.0, 0.30)), col + sweepCol * (beam * 0.10 + leadLine * 0.36), dMix);

        vec4 sf1 = pinpointStars(uv, asp, px, 24.0, 0.78, 0.008 * u_sky_star_phase, par * 0.007, u_time, 1.3, dMix);
        vec4 sf2 = pinpointStars(uv, asp, px, 14.0, 0.81, 0.017 * u_sky_star_phase, par * 0.015, u_time, 5.7, dMix);
        vec4 sf3 = pinpointStars(uv, asp, px,  8.5, 0.87, 0.030 * u_sky_star_phase, par * 0.024, u_time, 11.2, dMix);
        float sfA = clamp(sf1.a * 0.58 + sf2.a * 0.86 + sf3.a, 0.0, 1.0);
        vec3 sfPremul = sf1.rgb * (sf1.a * 0.58) + sf2.rgb * (sf2.a * 0.86) + sf3.rgb * sf3.a;
        vec3 sfTint = sfA > 0.0005 ? clamp(sfPremul / sfA, 0.0, 1.0) : vec3(0.24, 0.30, 0.52);
        col = mix(mix(col, sfTint, clamp(sfA * 0.58, 0.0, 0.74)), col + sfPremul, dMix);

        // Occasional delicate shooting star gliding across the upper observatory sky
        float mCycle = floor(u_time * 0.28);
        float mPhase = fract(u_time * 0.28);
        if (mPhase < 0.24) {
            float mp = mPhase / 0.24;
            float rx = 0.18 + hash21(vec2(mCycle, 3.1)) * 0.55;
            vec2 mStart = vec2(rx, 0.88);
            vec2 mEnd = vec2(rx + 0.26, 0.52);
            vec2 mHead = mix(mStart, mEnd, mp);
            vec2 mTail = mix(mStart, mEnd, max(0.0, mp - 0.34));
            float mT = 0.0;
            float mDist = sdSegment(uvAsp, mTail * asp, mHead * asp, mT);
            float mFade = sin(mp * 3.14159);
            float mStreak = invSmooth(0.15 * px, 1.6 * px, mDist) * pow(max(mT, 0.0), 1.8) * mFade;
            float mGlow = exp(-mDist * mDist / (9.0 * px * px)) * pow(max(mT, 0.0), 2.4) * mFade * 0.45;
            vec3 mCol = mix(vec3(0.18, 0.32, 0.65), vec3(0.95, 0.98, 1.0), dMix);
            col = mix(mix(col, mCol, clamp((mStreak + mGlow) * 0.7, 0.0, 0.85)), col + mCol * (mStreak * 0.95 + mGlow), dMix);
        }
    }

    // Constellation filaments + zipping light packets between practice sessions
    for (int i = 0; i < 47; i++) {
        if (i + 1 >= u_star_count) break;
        vec4 a = u_star_pos[i], b = u_star_pos[i + 1];
        vec2 pa = liveStarPos(i, a, aspect, u_time, par, u_error) * asp;
        vec2 pb = liveStarPos(i + 1, b, aspect, u_time, par, u_error) * asp;
        float segT = 0.0;
        float d = sdSegment(uvAsp, pa, pb, segT);
        float line = invSmooth(0.15 * px, 1.05 * px, d);
        float dimF = min(u_star_col[i].w, u_star_col[i + 1].w);
        float pulsePos = fract(u_sky_pulse_phase + float(i) * 0.29);
        float dTail = pulsePos - segT;
        float segEnds = smoothstep(0.0, 0.05, segT) * invSmooth(0.95, 1.0, segT);
        float packet = isHc ? 0.0 : ((dTail >= 0.0 && dTail < 0.24) ? exp(-dTail * 16.0) * segEnds : 0.0);
        float headGlow = isHc ? 0.0 : (exp(-sq((segT - pulsePos) * 32.0)) * segEnds);
        float pulseLine = isHc ? 0.0 : (invSmooth(0.2 * px, 1.8 * px, d) * (packet * 0.90 + headGlow * 1.25));
        vec3 lc = isHc ? mix(vec3(0.0, 0.0, 0.0), vec3(1.0, 1.0, 1.0), dMix) : mix(vec3(0.24, 0.32, 0.52), vec3(0.64, 0.82, 1.0), dMix);
        vec3 pc = mix(u_star_col[i].rgb, vec3(1.0), 0.60 * dMix);
        col = mix(col, lc, line * (isHc ? 0.72 : (0.28 + 0.14 * dMix)) * dimF);
        if (!isHc) {
            col = mix(mix(col, pc, clamp(pulseLine * 0.75 * dimF, 0.0, 1.0)), col + pc * pulseLine * 1.15 * dimF, dMix);
        }
    }

    // Jewel 4-point JWST diffraction session stars + hover sonar pings
    for (int i = 0; i < 48; i++) {
        if (i >= u_star_count) break;
        vec4 sp = u_star_pos[i], sc = u_star_col[i];
        vec2 liveP = liveStarPos(i, sp, aspect, u_time, par, u_error);
        vec2 d = (uv - liveP) * asp;
        float dist = length(d);
        float bright = sc.w;
        float twinkle = 0.82 + 0.18 * sin(u_time * (3.0 + mod(float(i), 5.0) * 0.65) + float(i) * 2.17);
        float boost = bright > 1.2 ? 1.24 : 1.0;

        float rCore = (1.55 + sp.z * 2.35) * px * boost;
        float core = invSmooth(max(0.0, rCore - 0.50 * px), rCore + 0.75 * px, dist) * bright;
        vec3 starRgb = u_record > 0.05 ? mix(sc.rgb, goldHi, u_record * 0.45) : sc.rgb;
        if (isHc) {
            vec3 hcStar = sp.w > 0.5 ? gold : sc.rgb;
            col = mix(col, hcStar, clamp(core * 1.15, 0.0, 1.0));
        } else {
            float tightHalo = exp(-dist * dist / max(rCore * rCore * 8.0, 0.0000005)) * 0.56 * bright * twinkle;
            float spikeLen = rCore * (7.5 + sp.z * 6.5) * boost;
            float spX = exp(-abs(d.y) / (0.78 * px)) * exp(-abs(d.x) / spikeLen);
            float spY = exp(-abs(d.x) / (0.78 * px)) * exp(-abs(d.y) / spikeLen);
            float spikes = (spX + spY) * 0.90 * bright * twinkle;

            vec3 darkStar = col + starRgb * (tightHalo + spikes * 0.95);
            darkStar = mix(darkStar, mix(starRgb, vec3(1.0), 0.86), clamp(core, 0.0, 1.0));
            vec3 lightStar = mix(col, starRgb, clamp(tightHalo * 0.55 + spikes * 0.52, 0.0, 0.88));
            lightStar = mix(lightStar, mix(starRgb, vec3(0.08, 0.10, 0.18), 0.25), clamp(core, 0.0, 1.0));
            col = mix(lightStar, darkStar, dMix);
        }

        if (bright > 1.2 && !isHc) {
            bool isRecordStar = sp.w > 0.5;
            vec3 ringBase = isRecordStar ? gold : starRgb;
            for (int rIdx = 0; rIdx < 2; rIdx++) {
                float pulse = fract(u_time * 0.95 + float(rIdx) * 0.5);
                float pr = rCore * 1.8 + pulse * 0.135;
                float ring = invSmooth(0.15 * px, 1.15 * px, abs(dist - pr)) * pow(max(1.0 - pulse, 0.0), 1.25);
                vec3 rc = mix(ringBase, isRecordStar ? goldHi : vec3(1.0), 0.58 * dMix);
                col = mix(mix(col, rc, clamp(ring * 0.80, 0.0, 1.0)), col + rc * ring * 1.15, dMix);
            }
        }
    }

    vec2 halfBox = 0.5 * u_res;
    float cornerR = clamp(u_corner_frac * u_res.y, 0.0, halfBox.y);
    vec2 q = abs(v_uv * u_res - halfBox) - (halfBox - vec2(cornerR));
    float sdBox = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - cornerR;
    fragColor = vec4(clamp(col, 0.0, 1.0), invSmooth(-0.65, 0.65, sdBox));
}

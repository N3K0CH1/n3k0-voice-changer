in vec2 v_uv;
out vec4 fragColor;

uniform float u_time;
uniform float u_bezel_phase;
uniform float u_spin_phase;
uniform float u_gyroid_phase;
uniform float u_energy;
uniform float u_dark;
uniform float u_hc;
uniform float u_record;
uniform float u_frost;
uniform float u_calib;
uniform float u_calib_prog;
uniform float u_muted;
uniform float u_error;
uniform float u_error_agitation;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform vec3 u_cc;
uniform int u_sat_count;
uniform vec4 u_sat_pos[8];
uniform vec4 u_sat_col[8];

const float PI = 3.14159265359;
const float TAU = 6.28318530718;

float sq(float x) { return x * x; }
float invSmooth(float lo, float hi, float x) { return 1.0 - smoothstep(lo, hi, x); }

float hash31(vec3 p) {
    p = fract(p * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

float noise3(vec3 p) {
    vec3 i = floor(p);
    vec3 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float n000 = hash31(i + vec3(0,0,0));
    float n100 = hash31(i + vec3(1,0,0));
    float n010 = hash31(i + vec3(0,1,0));
    float n110 = hash31(i + vec3(1,1,0));
    float n001 = hash31(i + vec3(0,0,1));
    float n101 = hash31(i + vec3(1,0,1));
    float n011 = hash31(i + vec3(0,1,1));
    float n111 = hash31(i + vec3(1,1,1));
    return mix(
        mix(mix(n000, n100, f.x), mix(n010, n110, f.x), f.y),
        mix(mix(n001, n101, f.x), mix(n011, n111, f.x), f.y),
        f.z
    );
}

vec3 aces(vec3 x) {
    const float a = 2.51, b = 0.03, c = 2.43, d = 0.59, e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);
}

float gyroidField(vec3 p, float t) {
    p *= 3.0;
    float g1 = dot(sin(p + t * 0.65), cos(p.yzx - t * 0.48));
    float g2 = dot(sin(p * 1.95 - t * 1.05), cos(p.zxy * 1.95 + t * 0.78));
    return g1 * 0.62 + g2 * 0.38;
}

mat2 rot2(float a) {
    float c = cos(a), s = sin(a);
    return mat2(c, -s, s, c);
}

float safeAtan(vec2 v) {
    return dot(v, v) > 1e-10 ? atan(v.y, v.x) : 0.0;
}

vec4 overPma(vec4 dst, vec3 srcRgb, float srcA) {
    srcA = clamp(srcA, 0.0, 1.0);
    return vec4(srcRgb * srcA + dst.rgb * (1.0 - srcA), srcA + dst.a * (1.0 - srcA));
}

vec4 glowBlend(vec4 dst, vec3 rgb, float strength, float dark) {
    strength = clamp(strength, 0.0, 1.0);
    float d = clamp(dark, 0.0, 1.0);
    vec4 darkOut = vec4(dst.rgb + rgb * strength, max(dst.a, strength * 0.85));
    vec4 lightOut = overPma(dst, rgb, strength * 0.72);
    return mix(lightOut, darkOut, d);
}

void drawSatellites(vec2 p, vec2 coreCenter, bool frontPass, inout vec4 acc) {
    for (int i = 0; i < 8; i++) {
        if (i >= u_sat_count) break;
        vec4 sp = u_sat_pos[i];
        vec4 sc = u_sat_col[i];
        bool isFront = sp.z >= 0.0;
        if (isFront != frontPass) continue;

        float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
        bool hc = u_hc > 0.5;
        float depthScale = 1.0 + sp.z * 0.22;
        vec2 spos = sp.xy;
        float sr = sp.w * depthScale;
        vec3 srgb = sc.rgb;
        if (sc.w > 1.5 && sc.w < 2.5) {
            if (hc) {
                srgb = mix(vec3(0.533, 0.075, 0.216), vec3(1.0, 0.420, 0.506), dMix);
            } else {
                vec3 warnCol = mix(vec3(0.745, 0.071, 0.235), vec3(0.984, 0.443, 0.522), dMix);
                srgb = warnCol * (0.65 + 0.35 * sin(u_time * 18.0));
            }
        }

        // Luminous radial energy filament tethering satellite straight into the Vocal Core
        vec2 toCore = coreCenter - spos;
        float len = max(length(toCore), 0.001);
        vec2 dir = toCore / len;
        vec2 perp = vec2(-dir.y, dir.x);
        float proj = clamp(dot(p - spos, dir) / len, 0.0, 1.0);
        vec2 curvePt = mix(spos, coreCenter, proj) + perp * sin(proj * PI) * 0.055;
        float dCurve = length(p - curvePt);
        float streamDir = (sc.w > 0.5 && sc.w < 1.5) ? -1.0 : 1.0;
        float beads = 0.55 + 0.45 * sin(proj * 26.0 - u_time * 7.5 * streamDir + float(i) * 2.1);
        float streamMask = exp(-dCurve * dCurve * 1900.0) * smoothstep(0.0, 0.10, proj) * invSmooth(0.26, 1.0, proj);
        float streamIntensity = streamMask * (0.38 + 0.62 * beads) * (0.48 + 0.52 * u_energy);
        if (hc) {
            acc = overPma(acc, srgb, streamMask * 0.85);
        } else {
            acc = glowBlend(acc, srgb, streamIntensity * mix(0.80, 0.94, dMix), dMix);
        }

        float ds = length(p - spos);
        float halo = exp(-ds * ds / max(sr * sr * 6.0, 0.0001));
        float bead = invSmooth(sr * 0.58, sr, ds);
        float spec = invSmooth(0.0, sr * 0.48, length(p - spos - vec2(-sr * 0.28, sr * 0.28)));
        vec3 beadCol = hc ? srgb : mix(srgb, vec3(1.0), mix(0.14, 0.30, dMix) + spec * mix(0.45, 0.70, dMix));

        if (!hc) {
            acc = glowBlend(acc, srgb, halo * mix(0.34, 0.58, dMix), dMix);
        }
        acc = overPma(acc, beadCol, bead);
    }
}

void main() {
    vec2 p = (v_uv - 0.5) * 2.0;
    float coreR = 0.49;
    bool isHc = u_hc > 0.5;

    vec2 errOffset = vec2(0.0);
    vec2 errTrail = vec2(0.0);
    float errAg = clamp(u_error_agitation, 0.0, 1.0);
    if (errAg > 0.005 && !isHc) {
        float et = u_time;
        float jx = sin(et * 9.7) * 0.42 + sin(et * 17.3 + 1.4) * 0.30 + cos(et * 29.1 + 0.7) * 0.16;
        float jy = cos(et * 11.3 + 0.5) * 0.42 + sin(et * 19.9 + 2.6) * 0.30 + sin(et * 31.7 + 1.9) * 0.16;
        errOffset = vec2(jx, jy) * 0.115 * errAg;
        float pt = et - 0.055;
        float px2 = sin(pt * 9.7) * 0.42 + sin(pt * 17.3 + 1.4) * 0.30 + cos(pt * 29.1 + 0.7) * 0.16;
        float py2 = cos(pt * 11.3 + 0.5) * 0.42 + sin(pt * 19.9 + 2.6) * 0.30 + sin(pt * 31.7 + 1.9) * 0.16;
        errTrail = vec2(px2, py2) * 0.115 * errAg;
    }

    vec2 pCore = p - errOffset;
    float rCore = length(pCore);
    vec2 pBezel = p - errOffset * 0.16;
    float rBezel = length(pBezel);

    vec3 cA = u_ca;
    vec3 cB = u_cb;
    vec3 cC = u_cc;
    vec3 idleTone = vec3(0.52, 0.64, 0.86);
    float wake = smoothstep(0.0, 0.32, u_energy);
    cA = mix(idleTone, cA, 0.52 + 0.48 * wake);

    vec3 errA = vec3(0.988, 0.282, 0.388);
    vec3 errB = vec3(0.882, 0.114, 0.282);
    vec3 errC = vec3(1.000, 0.480, 0.340);
    if (u_error > 0.005) {
        cA = mix(cA, errA, u_error * 0.88);
        cB = mix(cB, errB, u_error * 0.90);
        cC = mix(cC, errC, u_error * 0.85);
    }
    if (u_muted > 0.5) {
        float la = dot(cA, vec3(0.30, 0.59, 0.11));
        float lb = dot(cB, vec3(0.30, 0.59, 0.11));
        float lc = dot(cC, vec3(0.30, 0.59, 0.11));
        cA = vec3(la * 0.68, la * 0.72, la * 0.80);
        cB = vec3(lb * 0.68, lb * 0.72, lb * 0.80);
        cC = vec3(lc * 0.68, lc * 0.72, lc * 0.80);
    }
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
    vec3 gold = mix(vec3(0.541, 0.337, 0.000), vec3(0.961, 0.725, 0.259), dMix);
    vec3 goldHi = mix(vec3(0.573, 0.251, 0.055), vec3(1.0, 0.945, 0.72), dMix);
    vec3 frostCol = mix(vec3(0.012, 0.412, 0.631), vec3(0.58, 0.85, 0.98), dMix);
    vec3 calibAmber = isHc
        ? mix(vec3(0.471, 0.208, 0.059), vec3(0.992, 0.878, 0.278), dMix)
        : mix(vec3(0.573, 0.251, 0.055), vec3(0.961, 0.620, 0.043), dMix);
    vec3 calibEmerald = isHc
        ? mix(vec3(0.024, 0.306, 0.231), vec3(0.290, 0.871, 0.502), dMix)
        : mix(vec3(0.024, 0.373, 0.275), vec3(0.204, 0.827, 0.600), dMix);

    vec4 acc = vec4(0.0);

    if (!isHc) {
        if (dMix > 0.001) {
            float aura = exp(-rCore * rCore * 3.6) * (0.34 + u_energy * 0.38 + u_error * 0.24) * dMix;
            vec3 auraCol = mix(cA, cB, 0.5 + 0.5 * sin(u_time * 0.6 + pCore.x * 2.5));
            if (u_record > 0.05) auraCol = mix(auraCol, gold, u_record * 0.78);
            if (u_muted > 0.5) auraCol = vec3(0.42, 0.46, 0.54);
            acc = glowBlend(acc, auraCol, aura, 1.0);
        }
        if (dMix < 0.999) {
            vec2 cOff = pCore - vec2(0.07, -0.09);
            float cDist = length(cOff);
            float shadow = exp(-cDist * cDist * 5.2) * (0.22 + u_error * 0.08) * (1.0 - dMix);
            float caustBand = sin(cDist * 18.0 - u_time * 1.4 + safeAtan(cOff) * 2.0) * 0.5 + 0.5;
            vec3 prismCast = mix(cA, cB, caustBand);
            if (u_record > 0.05) prismCast = mix(prismCast, gold, u_record * 0.8);
            acc = overPma(acc, prismCast, shadow);
        }
    }

    // Spectrum-gradient 60-tick graduated acoustic bezel
    float bezelR = 0.74;
    float ringBand = abs(rBezel - bezelR);
    float ang = safeAtan(pBezel);
    float normAng = fract((ang + PI * 0.5) / TAU);
    float cwAng = fract((PI * 0.5 - ang) / TAU);

    float seg = normAng * 3.0;
    vec3 bezelGrad = seg < 1.0
        ? mix(cA, cB, seg)
        : (seg < 2.0 ? mix(cB, cC, seg - 1.0) : mix(cC, cA, seg - 2.0));
    if (u_record > 0.05) bezelGrad = mix(bezelGrad, gold, u_record);
    if (u_frost > 0.1) bezelGrad = mix(bezelGrad, frostCol, u_frost * 0.8);

    float guideRing = invSmooth(0.0015, isHc ? 0.014 : 0.0085, ringBand)
                    * (isHc ? 0.92 : (0.34 + u_energy * 0.16 + u_error * 0.14));
    vec3 ringCol = isHc
        ? mix(vec3(0.04, 0.05, 0.08), vec3(0.98, 0.99, 1.0), dMix)
        : mix(bezelGrad, vec3(0.85, 0.90, 0.98), dMix * 0.25);
    acc = overPma(acc, ringCol, guideRing);

    float tickIdx = normAng * 60.0;
    float tickDist = abs(fract(tickIdx + 0.5) - 0.5) / 60.0 * TAU * bezelR;
    bool isMajor = mod(floor(tickIdx + 0.5), 5.0) < 0.5;
    float tickHalfLen = isMajor ? 0.044 : 0.021;
    float tickMask = invSmooth(0.0015, isMajor ? 0.0068 : 0.0044, tickDist)
                   * invSmooth(tickHalfLen - 0.004, tickHalfLen + 0.006, ringBand);
    vec3 tickCol = isHc
        ? mix(vec3(0.04, 0.05, 0.08), vec3(0.98, 0.99, 1.0), dMix)
        : mix(vec3(0.22, 0.26, 0.36), vec3(0.84, 0.90, 0.98), dMix);
    acc = overPma(acc, tickCol, tickMask * (isHc ? (isMajor ? 0.96 : 0.62) : (isMajor ? 0.50 : 0.25)));

    // Dynamic RMS / Calibration progress arc on bezel
    if (u_calib > 0.5) {
        float capSpan = clamp(u_calib_prog, 0.06, 0.99);
        float capMask = invSmooth(0.003, isHc ? 0.020 : 0.015, ringBand)
                      * smoothstep(0.0, 0.015, cwAng)
                      * invSmooth(capSpan - 0.008, capSpan + 0.015, cwAng);
        vec3 capArcCol = mix(calibAmber, calibEmerald, clamp(cwAng / max(capSpan, 0.01), 0.0, 1.0) * 0.6);
        acc = overPma(acc, capArcCol, capMask * 0.98);
    } else {
        float arcSpan = clamp(0.22 + max(u_energy, u_error * 0.45) * 0.72, 0.20, 0.94);
        float errJitter = isHc ? 0.0 : u_error * sin(u_time * 22.0) * 0.028;
        float rotPhase = fract(normAng - u_bezel_phase + errJitter);
        float arcMask = invSmooth(0.003, isHc ? 0.020 : 0.014, ringBand)
                      * smoothstep(0.0, 0.06, rotPhase)
                      * invSmooth(arcSpan - 0.02, arcSpan + 0.02, rotPhase);
        vec3 arcCol = isHc
            ? (u_error > 0.5 ? mix(vec3(0.72, 0.11, 0.11), vec3(1.0, 0.36, 0.46), dMix)
                             : mix(vec3(0.01, 0.41, 0.63), vec3(0.22, 0.74, 0.97), dMix))
            : mix(cA, cC, rotPhase / max(arcSpan, 0.01));
        if (!isHc) {
            if (u_record > 0.05) arcCol = mix(arcCol, gold, u_record);
            if (u_frost > 0.2) arcCol = mix(arcCol, frostCol, u_frost);
        }
        float arcVis = isHc ? 1.0 : max(0.45 + 0.55 * smoothstep(0.0, 0.22, u_energy), u_error * 0.85);
        acc = overPma(acc, arcCol, arcMask * arcVis * (isHc ? 1.0 : 0.94));
        if (!isHc) {
            float headDist = abs(rotPhase - arcSpan);
            float arcHead = exp(-sq(headDist * 38.0)) * invSmooth(0.004, 0.032, ringBand);
            acc = glowBlend(acc, mix(arcCol, vec3(1.0), 0.50), arcHead * arcVis, u_dark);
        }
    }

    if (errAg > 0.005 && u_error > 0.05 && !isHc) {
        float ef = fract(u_time * 1.25);
        float er = 0.56 + ef * 0.38;
        float ep = exp(-sq((rBezel - er) * 32.0)) * (1.0 - ef) * u_error * errAg;
        acc = glowBlend(acc, errA, ep * 0.72, u_dark);

        float rTr = length(p - errTrail);
        float wakeRing = invSmooth(coreR - 0.10, coreR + 0.03, rTr) * smoothstep(coreR * 0.35, coreR * 0.95, rTr);
        acc = glowBlend(acc, errA, wakeRing * 0.34 * errAg, u_dark);
    }

    drawSatellites(p, errOffset, false, acc);

    // Raymarched 3D blown-glass + volumetric gyroid vocal plasma sphere
    if (rCore < coreR + 0.025) {
        float edgeAA = invSmooth(coreR - 0.006, coreR + 0.012, rCore);
        if (isHc) {
            vec3 hcBg = mix(vec3(0.96, 0.98, 1.0), vec3(0.03, 0.04, 0.07), dMix);
            vec3 hcCore = u_error > 0.5
                ? mix(vec3(0.72, 0.11, 0.11), vec3(1.0, 0.36, 0.46), dMix)
                : mix(vec3(0.01, 0.41, 0.63), vec3(0.22, 0.74, 0.97), dMix);
            float innerRing = invSmooth(0.004, 0.030, abs(rCore - coreR * 0.62));
            float outerRim = invSmooth(0.008, 0.046, abs(rCore - (coreR - 0.014)));
            vec3 hcRim = mix(vec3(0.0), vec3(1.0), dMix);
            vec3 hcCol = mix(hcBg, hcCore, invSmooth(coreR * 0.18, coreR * 0.85, rCore) * 0.88);
            hcCol = mix(hcCol, hcRim, clamp(innerRing * 0.55 + outerRim, 0.0, 1.0));
            acc = overPma(acc, hcCol, edgeAA);
        } else {
            float z2 = max(coreR * coreR - rCore * rCore, 0.0);
            float z = sqrt(z2);
            vec3 N = normalize(vec3(pCore, z));
            vec3 V = vec3(0.0, 0.0, 1.0);
            vec3 L1 = normalize(vec3(-0.46, 0.62, 0.63));
            vec3 L2 = normalize(vec3(0.64, -0.44, 0.62));
            float NoV = clamp(dot(N, V), 0.0, 1.0);

            vec3 accum = vec3(0.0);
            float densSum = 0.0;
            vec3 rayDir = refract(-V, N, 1.0 / 1.42);
            vec3 pos = vec3(pCore / coreR, z / coreR);
            float spin = u_spin_phase;

            for (int s = 0; s < 10; s++) {
                float ft = (float(s) + 0.5) / 10.0;
                vec3 sp = pos + rayDir * (ft * 1.38);
                sp.xz = rot2(spin * 0.65) * sp.xz;
                sp.xy = rot2(spin * 0.26 + ft * 0.65) * sp.xy;
                float g = gyroidField(sp, u_gyroid_phase);
                float ribbon = pow(exp(-abs(g) * (4.8 - min(u_energy + u_error * 0.5, 1.0) * 0.45)), 1.45);
                float heart = exp(-dot(sp, sp) * 2.6) * (0.24 + min(u_energy + u_error * 0.65, 1.1) * 0.30);

                vec3 tint = mix(cA, cB, clamp(sp.y * 0.68 + 0.5, 0.0, 1.0));
                tint = mix(tint, cC, clamp(ribbon * 0.72 + sp.x * 0.42, 0.0, 1.0));
                if (u_record > 0.02) tint = mix(tint, mix(gold, goldHi, ribbon * 0.72), u_record * 0.92);
                if (u_frost > 0.02) {
                    float ice = noise3(sp * 6.0);
                    tint = mix(tint, frostCol * (0.72 + 0.32 * ice), u_frost * 0.85);
                }
                if (u_muted > 0.5) {
                    float lum = dot(tint, vec3(0.3, 0.59, 0.11));
                    tint = vec3(lum * 0.66, lum * 0.70, lum * 0.78);
                }
                float w = (ribbon * 0.84 + heart * 0.30) * (1.0 - ft * 0.32);
                accum += tint * w;
                densSum += w;
            }
            float fillFactor = clamp(densSum * 0.40, 0.0, 0.88);
            vec3 ribbonCol = accum / max(densSum, 0.38);

            vec3 H1 = normalize(L1 + V);
            vec3 H2 = normalize(L2 + V);
            float specMain = pow(max(dot(N, H1), 0.0), 96.0);
            float specSharp = pow(max(dot(N, H1), 0.0), 300.0);
            float specRim = pow(max(dot(N, H2), 0.0), 28.0);
            float rimInv = max(1.0 - NoV, 0.0);
            vec3 dispRim = vec3(pow(rimInv, 2.7), pow(rimInv, 3.4), pow(rimInv, 4.2))
                * mix(mix(cA, cC, 0.48), goldHi, u_record);

            float errFlicker = 1.0 + 0.14 * sin(u_time * 18.0) * u_error;
            vec3 darkSphere = vec3(0.0);
            if (dMix > 0.001) {
                vec3 obsidianCore = mix(vec3(0.018, 0.024, 0.056), vec3(0.075, 0.014, 0.028), u_error * 0.75);
                float plasmaGain = (0.66 + min(u_energy + u_error * 0.55, 1.15) * 0.48) * errFlicker;
                darkSphere = mix(obsidianCore, ribbonCol * plasmaGain, fillFactor * (0.64 + 0.24 * NoV));
                darkSphere *= mix(0.68, 1.0, smoothstep(0.0, 0.34, NoV));
                darkSphere += dispRim * (0.64 + min(u_energy + u_error * 0.5, 1.0) * 0.24);
                darkSphere += vec3(0.94, 0.98, 1.0) * (specMain * 0.42 + specSharp * 0.88);
                darkSphere += mix(cC, gold, u_record) * specRim * 0.22;
                darkSphere = aces(darkSphere * 1.12);
            }
            vec3 lightSphere = vec3(0.0);
            if (dMix < 0.999) {
                vec3 crystalBase = mix(vec3(0.92, 0.96, 0.995), vec3(0.99, 0.91, 0.93), u_error * 0.65);
                vec3 deepInk = mix(cA * 0.68, cB * 0.78, 0.5) * 0.84;
                vec3 inkSwirl = mix(deepInk, ribbonCol * 0.84 * errFlicker, 0.70);
                lightSphere = mix(crystalBase, inkSwirl, clamp(fillFactor * 0.86 + 0.14 * (1.0 - NoV), 0.0, 0.86));
                lightSphere *= mix(0.70, 1.0, smoothstep(0.02, 0.32, NoV));
                lightSphere += dispRim * 0.38;
                lightSphere += vec3(1.0) * (specMain * 0.58 + specSharp * 1.0);
                lightSphere = clamp(lightSphere, 0.0, 1.0);
            }
            vec3 sphereCol = mix(lightSphere, darkSphere, dMix);
            float rimLine = invSmooth(0.0, 0.042, abs(rCore - (coreR - 0.010)));
            vec3 rimTint = mix(mix(vec3(0.86, 0.95, 1.0), vec3(1.0, 0.72, 0.76), u_error * 0.80), goldHi, u_record);
            sphereCol += rimTint * rimLine * mix(0.55, 0.38, dMix);
            acc = overPma(acc, clamp(sphereCol, 0.0, 1.0), edgeAA);
        }
    }

    if (u_record > 0.02 && !isHc) {
        float rr = coreR + (1.0 - u_record) * 0.42;
        float ring = exp(-sq((rCore - rr) * 62.0)) * u_record;
        acc = glowBlend(acc, goldHi, ring, u_dark);
    }

    drawSatellites(p, errOffset, true, acc);

    // Straight RGBA output for Slint 1.19 FemtoVG BorrowedOpenGLTexture (0% Porcelain Light dark fringe!)
    float rawA = clamp(acc.a, 0.0, 1.0);
    vec3 safeZeroRgb = mix(vec3(0.965, 0.957, 0.933), vec3(0.035, 0.042, 0.064), dMix);
    vec3 outRgb = rawA > 0.0005 ? clamp(acc.rgb / rawA, 0.0, 1.0) : safeZeroRgb;
    float edgeFade = invSmooth(0.90, 0.995, max(abs(p.x), abs(p.y)));
    float outA = clamp(rawA * edgeFade, 0.0, 1.0);
    fragColor = vec4(outRgb, outA);
}

cbuffer Params : register(b0) {
    float4 srcRect;    // (x, y, w, h) in capture UV [0..1]
    float4 destRect;   // (x, y, w, h) in output pixels
    float4 opts;       // x=sharpness (0..1), y=mode (1=FSR1, 2=Anime4K, 3=CAS, 4=CNN), z=compare (0/1), w=outScale
    float4 dims;       // x=1/srcW, y=1/srcH, z=1/outW, w=1/outH
    float4 color;      // x=brightness (-0.3..0.3), y=contrast (-0.3..0.3), z=saturation (-0.5..0.5), w=warmth (0..1)
    float4 extra;      // x=compareSplit (0.05..0.95), y=deband (0/1)
};

Texture2D tex0 : register(t0);
Texture2D texRaw : register(t1);
SamplerState samLin : register(s0);

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv = uv;
    return o;
}

float luma(float3 c) {
    return dot(c, float3(0.299, 0.587, 0.114));
}

float3 sampleCap(float2 normUv) {
    float2 u = srcRect.xy + clamp(normUv, 0.0, 1.0) * srcRect.zw;
    return tex0.SampleLevel(samLin, u, 0).rgb;
}

// v1.1.0 Deband：背景グラデーションの縞・JPEG のブロック感をならす。
// 周りの 4 点（向きは画素ごとにずらす）がどれも近い色のときだけ平均に置き換えるので、輪郭や文字はそのまま
float hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float3 deband(float2 uv, float3 c) {
    float a = hash12(uv / dims.xy) * 6.2831853;
    float r = 10.0 + hash12(uv / dims.xy + 17.0) * 6.0;
    float2 o1 = float2(cos(a), sin(a)) * r * dims.xy;
    float2 o2 = float2(-o1.y, o1.x);
    float3 s1 = sampleCap(uv + o1);
    float3 s2 = sampleCap(uv - o1);
    float3 s3 = sampleCap(uv + o2);
    float3 s4 = sampleCap(uv - o2);
    float3 avg = (s1 + s2 + s3 + s4) * 0.25;
    float3 d = max(max(abs(s1 - c), abs(s2 - c)), max(abs(s3 - c), abs(s4 - c)));
    float th = 0.018;
    return all(d < th) ? avg : c;
}

float4 PSPre(VSOut input) : SV_TARGET {
    float2 uv = input.uv;
    float2 dx = float2(dims.x, 0.0);
    float2 dy = float2(0.0, dims.y);
    int mode = int(opts.y + 0.5);

    float3 c  = sampleCap(uv);
    if (extra.y > 0.5) {
        c = deband(uv, c);
    }
    if (mode == 1 || mode == 4) {
        return float4(c, 1.0);
    }

    float3 tl = sampleCap(uv - dx - dy);
    float3 tc = sampleCap(uv - dy);
    float3 tr = sampleCap(uv + dx - dy);
    float3 ml = sampleCap(uv - dx);
    float3 mr = sampleCap(uv + dx);
    float3 bl = sampleCap(uv - dx + dy);
    float3 bc = sampleCap(uv + dy);
    float3 br = sampleCap(uv + dx + dy);

    float3 mn = min(min(min(tl, tr), min(bl, br)), min(min(tc, bc), min(ml, mr)));
    float3 mx = max(max(max(tl, tr), max(bl, br)), max(max(tc, bc), max(ml, mr)));
    mn = min(mn, c);
    mx = max(mx, c);

    if (mode == 2) {
        float gx = -luma(tl) - 2.0*luma(ml) - luma(bl) + luma(tr) + 2.0*luma(mr) + luma(br);
        float gy = -luma(tl) - 2.0*luma(tc) - luma(tr) + luma(bl) + 2.0*luma(bc) + luma(br);
        float grad = saturate(sqrt(gx*gx + gy*gy) * 1.35);

        float3 blur = (tl + tr + bl + br + 2.0*(tc + bc + ml + mr) + 4.0*c) * (1.0 / 16.0);
        float3 deblur = clamp(c + (c - blur) * (0.45 + opts.x * 0.65), mn, mx);

        float lc = luma(deblur);
        float lMin = luma(mn);
        float lMax = luma(mx);
        float darkBias = saturate((lMax - lc) / max(lMax - lMin, 0.02));
        float3 thin = lerp(deblur, mn, grad * darkBias * (0.28 + opts.x * 0.34));
        float3 crisp = lerp(thin, mx, grad * (1.0 - darkBias) * (0.14 + opts.x * 0.20));
        return float4(saturate(crisp), 1.0);
    } else {
        float3 avg4 = (tc + bc + ml + mr) * 0.25;
        float3 sharp = clamp(c + (c - avg4) * (0.35 + opts.x * 0.65), mn, mx);
        return float4(saturate(sharp), 1.0);
    }
}

float3 sampleSrc(float2 uv) {
    return tex0.SampleLevel(samLin, clamp(uv, 0.0, 1.0), 0).rgb;
}

float3 fsrEasu2x(float2 uv) {
    float2 invSrc = dims.xy;
    float2 srcSize = 1.0 / max(invSrc, float2(1e-5, 1e-5));
    float2 pp = uv * srcSize - 0.5;
    float2 fp = floor(pp);
    float2 f = pp - fp;
    float2 p0 = (fp + 0.5) * invSrc;

    float3 b  = sampleSrc(p0 + float2( 0.0, -1.0) * invSrc);
    float3 c  = sampleSrc(p0 + float2( 1.0, -1.0) * invSrc);
    float3 e  = sampleSrc(p0 + float2(-1.0,  0.0) * invSrc);
    float3 f0 = sampleSrc(p0);
    float3 g  = sampleSrc(p0 + float2( 1.0,  0.0) * invSrc);
    float3 h  = sampleSrc(p0 + float2( 2.0,  0.0) * invSrc);
    float3 i  = sampleSrc(p0 + float2(-1.0,  1.0) * invSrc);
    float3 j  = sampleSrc(p0 + float2( 0.0,  1.0) * invSrc);
    float3 k  = sampleSrc(p0 + float2( 1.0,  1.0) * invSrc);
    float3 l  = sampleSrc(p0 + float2( 2.0,  1.0) * invSrc);
    float3 n  = sampleSrc(p0 + float2( 0.0,  2.0) * invSrc);
    float3 o  = sampleSrc(p0 + float2( 1.0,  2.0) * invSrc);

    float lb = luma(b), lc = luma(c), le = luma(e), lf = luma(f0);
    float lg = luma(g), lh = luma(h), li = luma(i), lj = luma(j);
    float lk = luma(k), ll = luma(l), ln = luma(n), lo = luma(o);

    float wx0 = (1.0 - f.x) * (1.0 - f.y);
    float wx1 = f.x * (1.0 - f.y);
    float wx2 = (1.0 - f.x) * f.y;
    float wx3 = f.x * f.y;

    float2 dir = float2(lg - le, lj - lb) * wx0
               + float2(lh - lf, lk - lc) * wx1
               + float2(lk - li, ln - lf) * wx2
               + float2(ll - lj, lo - lg) * wx3;
    float dLen2 = dot(dir, dir);
    float2 nDir = dLen2 > 1e-5 ? dir * rsqrt(dLen2) : float2(1.0, 0.0);
    float len = saturate(sqrt(dLen2) * 2.2);
    float stretch = 1.0 / max(abs(nDir.x), abs(nDir.y));
    float2 scale = float2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + (0.25 - 0.04) * len;
    float clp = 1.0 / lob;

    float3 sum = 0.0;
    float wSum = 0.0;
    float2 offs[12] = {
        float2(0,-1), float2(1,-1),
        float2(-1,0), float2(0,0), float2(1,0), float2(2,0),
        float2(-1,1), float2(0,1), float2(1,1), float2(2,1),
        float2(0,2),  float2(1,2)
    };
    float3 cols[12] = { b, c, e, f0, g, h, i, j, k, l, n, o };

    [unroll]
    for (int t = 0; t < 12; t++) {
        float2 d = offs[t] - f;
        float2 r = float2(d.x * nDir.x + d.y * nDir.y, d.x * -nDir.y + d.y * nDir.x) * scale;
        float d2 = min(dot(r, r), clp);
        float wB = 0.4 * d2 - 1.0;
        float wA = lob * d2 - 1.0;
        float w = (wB * wB) * (wA * wA);
        sum += cols[t] * w;
        wSum += w;
    }

    float3 min4 = min(min(f0, g), min(j, k));
    float3 max4 = max(max(f0, g), max(j, k));
    return clamp(sum / max(wSum, 1e-5), min4, max4);
}

float lanczos2(float x) {
    x = abs(x);
    if (x < 1e-5) return 1.0;
    if (x >= 2.0) return 0.0;
    float px = 3.14159265 * x;
    return (sin(px) / px) * (sin(px * 0.5) / (px * 0.5));
}

float3 sampleLanczos2x(float2 uv) {
    float2 invSrc = dims.xy;
    float2 srcSize = 1.0 / max(invSrc, float2(1e-5, 1e-5));
    float2 pp = uv * srcSize - 0.5;
    float2 fp = floor(pp);
    float2 f = pp - fp;
    float3 sum = 0.0;
    float wSum = 0.0;
    [unroll]
    for (int y = -1; y <= 2; y++) {
        float wy = lanczos2(float(y) - f.y);
        [unroll]
        for (int x = -1; x <= 2; x++) {
            float w = lanczos2(float(x) - f.x) * wy;
            sum += sampleSrc((fp + float2(x, y) + 0.5) * invSrc) * w;
            wSum += w;
        }
    }
    return saturate(sum / max(wSum, 1e-5));
}

float4 PSUp2x(VSOut input) : SV_TARGET {
    float2 uv = input.uv;
    int mode = int(opts.y + 0.5);
    if (mode == 3) {
        return float4(sampleLanczos2x(uv), 1.0);
    }
    float3 easu = fsrEasu2x(uv);
    if (mode == 2) {
        float2 d = dims.xy * 0.5;
        float3 n0 = sampleSrc(uv + float2(0, -d.y));
        float3 s0 = sampleSrc(uv + float2(0,  d.y));
        float3 w0 = sampleSrc(uv + float2(-d.x, 0));
        float3 e0 = sampleSrc(uv + float2( d.x, 0));
        float3 mn = min(min(n0, s0), min(w0, e0));
        float3 mx = max(max(n0, s0), max(w0, e0));
        float3 hi = easu + (easu - 0.25 * (n0 + s0 + w0 + e0)) * (0.35 + opts.x * 0.55);
        return float4(clamp(hi, min(mn, easu), max(mx, easu)), 1.0);
    }
    return float4(easu, 1.0);
}

float3 sampleUp2xFiltered(float2 normUv) {
    float2 texel = dims.xy * 0.5;
    float2 off = texel * (opts.w < 1.95 ? 0.45 : 0.0);
    if (off.x <= 0.0) {
        return tex0.SampleLevel(samLin, normUv, 0).rgb;
    }
    float3 c0 = tex0.SampleLevel(samLin, normUv + float2(-off.x, -off.y), 0).rgb;
    float3 c1 = tex0.SampleLevel(samLin, normUv + float2( off.x, -off.y), 0).rgb;
    float3 c2 = tex0.SampleLevel(samLin, normUv + float2(-off.x,  off.y), 0).rgb;
    float3 c3 = tex0.SampleLevel(samLin, normUv + float2( off.x,  off.y), 0).rgb;
    return (c0 + c1 + c2 + c3) * 0.25;
}

// v1.1.1 比較画像の Before：元の絵を線形で拡大しただけのもの
float4 PSRaw(VSOut input) : SV_TARGET {
    float2 capUv = srcRect.xy + input.uv * srcRect.zw;
    return float4(texRaw.SampleLevel(samLin, capUv, 0).rgb, 1.0);
}

float4 PSCopy(VSOut input) : SV_TARGET {
    return float4(tex0.SampleLevel(samLin, input.uv, 0).rgb, 1.0);
}

float4 PSFinish(VSOut input) : SV_TARGET {
    float2 px = input.pos.xy;
    if (px.x < destRect.x || px.y < destRect.y ||
        px.x >= destRect.x + destRect.z || px.y >= destRect.y + destRect.w) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float2 normUv = (px - destRect.xy) / max(destRect.zw, float2(1.0, 1.0));

    if (opts.z > 0.5) {
        float splitRatio = clamp(extra.x > 0.01 ? extra.x : 0.5, 0.05, 0.95);
        float midX = destRect.x + destRect.z * splitRatio;
        float midY = destRect.y + destRect.w * 0.5;
        if (abs(px.x - midX) < 1.3 || (abs(px.x - midX) < 6.0 && abs(px.y - midY) < 14.0)) {
            return float4(0.48, 0.80, 1.0, 1.0);
        }
        if (px.x < midX) {
            float2 capUv = srcRect.xy + clamp(normUv, 0.0, 1.0) * srcRect.zw;
            return float4(texRaw.SampleLevel(samLin, capUv, 0).rgb, 1.0);
        }
    }

    float stepScale = max(0.85, opts.w * 0.55);
    float2 d = dims.xy * 0.5 * stepScale;

    float3 e = sampleUp2xFiltered(normUv);
    float3 b = tex0.SampleLevel(samLin, normUv + float2( 0.0, -d.y), 0).rgb;
    float3 l = tex0.SampleLevel(samLin, normUv + float2(-d.x,  0.0), 0).rgb;
    float3 r = tex0.SampleLevel(samLin, normUv + float2( d.x,  0.0), 0).rgb;
    float3 h = tex0.SampleLevel(samLin, normUv + float2( 0.0,  d.y), 0).rgb;

    float3 mn = min(min(min(b, l), min(r, h)), e);
    float3 mx = max(max(max(b, l), max(r, h)), e);

    float s = saturate(opts.x);
    float3 avg = (b + l + r + h) * 0.25;
    float3 contrast = mx - mn;
    float3 edgeMask = saturate(contrast * 6.0);
    float3 sharp = e + (e - avg) * (s * 1.35) * (0.35 + 0.65 * edgeMask);
    float3 guard = contrast * (0.18 + 0.22 * s);
    float3 outCol = clamp(sharp, mn - guard, mx + guard);

    if (int(opts.y + 0.5) == 2 && s > 0.05) {
        outCol = saturate((outCol - 0.5) * (1.0 + 0.06 * s) + 0.5);
    }

    // 色味・明るさ・ナイトモード補正
    outCol += color.x;
    outCol = (outCol - 0.5) * (1.0 + color.y) + 0.5;
    float lum = luma(outCol);
    outCol = lerp(float3(lum, lum, lum), outCol, 1.0 + color.z);
    float w = saturate(color.w);
    outCol *= float3(1.0, 1.0 - 0.14 * w, 1.0 - 0.36 * w);

    // v1.5.0（B-05）HDR の画面で白っぽい・くすむときの補正（extra.z = 明るさの倍率、extra.w = ガンマ。どちらも 1 で何もしない）
    float gainHdr = extra.z > 0.01 ? extra.z : 1.0;
    float gammaHdr = extra.w > 0.01 ? extra.w : 1.0;
    outCol = pow(saturate(outCol), gammaHdr) * gainHdr;
    return float4(saturate(outCol), 1.0);
}

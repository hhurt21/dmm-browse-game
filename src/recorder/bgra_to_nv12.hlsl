cbuffer ConvertParams : register(b0) {
    uint2 src_size;
    uint2 dst_size;
    int4 src_rect;
    int4 dst_rect;
    // v0.9 プライバシーマスク：x = 数, y = モザイクの粗さ（出力 px）
    uint4 mask_info;
    // 隠す範囲（ゲーム画面に対する割合 x0, y0, x1, y1）最大 8 個
    float4 masks[8];
};

Texture2D<float4> SrcTex : register(t0);
RWTexture2D<unorm float> OutY : register(u0);
RWTexture2D<unorm float2> OutUV : register(u1);
SamplerState LinearClamp : register(s0);

float3 sample_bgra(float2 dst_px) {
    if (dst_px.x < (float)dst_rect.x || dst_px.y < (float)dst_rect.y ||
        dst_px.x >= (float)(dst_rect.x + dst_rect.z) || dst_px.y >= (float)(dst_rect.y + dst_rect.w)) {
        return float3(0.0, 0.0, 0.0);
    }
    float u = (dst_px.x - (float)dst_rect.x + 0.5) / max((float)dst_rect.z, 1.0);
    float v = (dst_px.y - (float)dst_rect.y + 0.5) / max((float)dst_rect.w, 1.0);
    [loop] for (uint i = 0; i < min(mask_info.x, 8u); i++) {
        float4 m = masks[i];
        if (u >= m.x && u < m.z && v >= m.y && v < m.w) {
            // 範囲の中は粗いブロックの中心の色にそろえる（モザイク）
            float bu = max((float)mask_info.y, 4.0) / max((float)dst_rect.z, 1.0);
            float bv = max((float)mask_info.y, 4.0) / max((float)dst_rect.w, 1.0);
            u = (floor(u / bu) + 0.5) * bu;
            v = (floor(v / bv) + 0.5) * bv;
            break;
        }
    }
    float sx = ((float)src_rect.x + u * (float)src_rect.z) / max((float)src_size.x, 1.0);
    float sy = ((float)src_rect.y + v * (float)src_rect.w) / max((float)src_size.y, 1.0);
    return SrcTex.SampleLevel(LinearClamp, float2(sx, sy), 0.0).rgb;
}

float rgb_to_y_bt709(float3 rgb) {
    float y = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
    return saturate((16.0 / 255.0) + y * (219.0 / 255.0));
}

float2 rgb_to_uv_bt709(float3 rgb) {
    float cb = -0.114572 * rgb.r - 0.385428 * rgb.g + 0.500000 * rgb.b;
    float cr =  0.500000 * rgb.r - 0.454153 * rgb.g - 0.045847 * rgb.b;
    return saturate(float2(0.5, 0.5) + float2(cb, cr) * (224.0 / 255.0));
}

[numthreads(8, 8, 1)]
void CS_Y(uint3 dtid : SV_DispatchThreadID) {
    if (dtid.x >= dst_size.x || dtid.y >= dst_size.y) return;
    float3 rgb = sample_bgra(float2((float)dtid.x, (float)dtid.y));
    OutY[dtid.xy] = rgb_to_y_bt709(rgb);
}

[numthreads(8, 8, 1)]
void CS_UV(uint3 dtid : SV_DispatchThreadID) {
    uint2 uv_size = dst_size / 2;
    if (dtid.x >= uv_size.x || dtid.y >= uv_size.y) return;
    float2 base = float2((float)(dtid.x * 2), (float)(dtid.y * 2));
    float3 c0 = sample_bgra(base + float2(0.0, 0.0));
    float3 c1 = sample_bgra(base + float2(1.0, 0.0));
    float3 c2 = sample_bgra(base + float2(0.0, 1.0));
    float3 c3 = sample_bgra(base + float2(1.0, 1.0));
    float3 avg = (c0 + c1 + c2 + c3) * 0.25;
    OutUV[dtid.xy] = rgb_to_uv_bt709(avg);
}

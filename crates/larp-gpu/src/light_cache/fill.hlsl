// Ported from PengVIn light_cache/fill.comp to D3D12 HLSL SM 6.6.
// Fills cached rough-reflection radiance directly into the output image
// or captures newly shaded reflection pixels into the cache buffer.

cbuffer FillParams : register(b0) {
    uint g_width;
    uint g_height;
    uint g_radOff;
    uint g_pad0;
};

Texture2D<float4> tShaded : register(t0);
RWTexture2D<float4> uLit : register(u0);
RWByteAddressBuffer bRadiance : register(u1);

#define UNLIT 0xffffffffu

float3 unpackLight(uint v) {
    uint3 m = uint3(v & 511u, (v >> 9u) & 511u, (v >> 18u) & 511u);
    return float3(m) * exp2(float(v >> 27u) - 24.0);
}

uint packLight(float3 light) {
    light = clamp(light, 0.0, 65000.0);
    uint e = (asuint(max(max(light.r, light.g), max(light.b, 1.52587890625e-5))) + 0x07804000u) & 0x7f800000u;
    uint3 bits = asuint(light + asfloat(e));
    return ((e << 4u) + 0x10000000u) | ((bits.b & 0x1ffu) << 18u) | ((bits.g & 0x1ffu) << 9u) | (bits.r & 0x1ffu);
}

[numthreads(8, 8, 1)]
void main(uint3 dtid : SV_DispatchThreadID) {
    if (dtid.x >= g_width || dtid.y >= g_height) return;
    uint at = dtid.y * g_width + dtid.x;
    uint off = g_radOff + at * 4u;
    uint light = bRadiance.Load(off);
    if (light != UNLIT) {
        uLit[dtid.xy] = float4(unpackLight(light), 1.0);
        return;
    }
    float3 c = tShaded.Load(int3(dtid.xy, 0)).rgb;
    if (all(isfinite(c))) {
        bRadiance.Store(off, packLight(c));
    }
}

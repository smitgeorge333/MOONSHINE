// Ported from PengVIn light_cache/reflect.comp to D3D12 HLSL SM 6.6.
// Rough-reflection spatial radiance cache lookup.
#include "common.hlsli"

Texture2D<uint> tRays : register(t8);
Texture2D<float> tDepths : register(t9);
Texture2D<float4> tSurfaces : register(t10);
Texture2D<uint> tMaterials : register(t11);
RWTexture2D<uint> uKept : register(u13);

#define UNTRACED 0x20000000u
#define BINS_MAX 0x4000u
#define ROUGH_MIN 0.25

float3 octahedral(uint packed) {
    float2 f = float2(
        float(packed & 0xfffu) * (2.0 / 4095.0) - 1.0,
        float((packed >> 12u) & 0xfffu) * (2.0 / 4095.0) - 1.0
    );
    float3 n = float3(f.x, f.y, 1.0 - abs(f.x) - abs(f.y));
    float t = saturate(-n.z);
    n.x += (n.x >= 0.0) ? -t : t;
    n.y += (n.y >= 0.0) ? -t : t;
    return normalize(n);
}

[numthreads(8, 8, 1)]
void main(uint3 dtid : SV_DispatchThreadID) {
    uint w = max(g_pad0 & 0xffffu, 1u);
    uint h = max(g_pad0 >> 16u, 1u);
    if (dtid.x >= w || dtid.y >= h) return;

    uint at = dtid.y * w + dtid.x;
    uint ray = tRays.Load(int3(dtid.xy, 0));
    if (g_objectCount == 0u || (int)ray >= 0 || ray == 0xffffffffu || (ray & UNTRACED) != 0u) {
        bRadiance.Store(g_radianceOff + at * 4u, UNLIT);
        return;
    }
    uint mat = tMaterials.Load(int3(dtid.xy, 0));
    if ((mat & ~SPECIAL) >= min(g_binCount, BINS_MAX)) {
        bRadiance.Store(g_radianceOff + at * 4u, UNLIT);
        return;
    }
    float4 surf = tSurfaces.Load(int3(dtid.xy, 0));
    if (surf.a < ROUGH_MIN) {
        bRadiance.Store(g_radianceOff + at * 4u, UNLIT);
        return;
    }
    uint3 hit = bHits.Load3(g_hitsOff + at * 12u);
    if (hit.x == 0xffffffffu) {
        bRadiance.Store(g_radianceOff + at * 4u, UNLIT);
        return;
    }
    uint slot = scramble(uint4(hit.x, hit.y, hit.z, g_now & 0xffffu)).x & g_slotMask;
    Cell c = loadCell(slot);
    if ((c.state & SAMPLES) >= TRUSTED && (c.state & DOUBTED) == 0u) {
        uint packed = packLight(c.light * loadExposure(1u));
        bRadiance.Store(g_radianceOff + at * 4u, packed);
        uKept[dtid.xy] = NONE_MAT;
        uint binIdx = mat & ~SPECIAL;
        if (binIdx < g_binCount) {
            uint dummy;
            bBins.InterlockedAdd(g_binsOff + binIdx * 4u, 0xffffffffu, dummy);
        }
    } else {
        bRadiance.Store(g_radianceOff + at * 4u, UNLIT);
    }
}

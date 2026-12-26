// GI Radiance Cache: regions decay + slot sweep pass (HLSL SM 6.6).
#include "common.hlsli"

#define ALARMS 2u
#define CALM 64u

void updateWhole() {
    Region all = loadRegion(g_regionMask + 1u);
    float2 votes = all.kept.yz * 0.5 + float2(float(cCounters.Load(CNT_APART)), float(cCounters.Load(CNT_COMPARED)));
    if (cut(all) || (votes.y >= 64.0 && votes.x > 0.5 * votes.y)) {
        all.changed = g_now;
        votes = float2(0.0, 0.0);
    }
    all.kept = float3(loadExposure(1u), votes);
    all.sums = uint4(asuint(sunlight()), 1u);
    storeRegion(g_regionMask + 1u, all);
}

void sweepSlot(uint n) {
    uint turns = max((g_slotMask + 1u) / (g_regionMask + 1u), 1u);
    uint slot = n * turns + (g_now % turns);
    uint2 held = cSlots.Load2(slot * 8u);
    if (held.x == 0u) return;
    uint state = cCells.Load(slot * 16u + 12u);
    if (((g_now - held.y) & 0xffffu) > FORGOTTEN) {
        cSlots.Store2(slot * 8u, uint2(0u, 0u));
    } else if ((state & SAMPLES) != 0u && ((g_now - (state >> 16u)) & 0xffffu) > FORGOTTEN) {
        cCells.Store(slot * 16u + 12u, 0u);
    }
}

[numthreads(64, 1, 1)]
void main(uint3 dtid : SV_DispatchThreadID) {
    uint n = dtid.x;
    if (n == 0u) updateWhole();
    sweepSlot(n);
    Region reg = loadRegion(n);
    if (reg.sums.z == 0u && reg.kept.z == 0.0) return;
    float3 kept = reg.kept * (reg.kept.z > 16.0 ? 0.75 : 0.97)
        + float3(reg.sums.xyz) * float3(1.0 / 16.0, 1.0 / 16.0, 1.0);
    if (kept.z < 0.5) kept = float3(0.0, 0.0, 0.0);
    float limit = 0.12 + 1.2 / sqrt(max(kept.z, 1.0));
    bool drifted = kept.z >= 6.0 && abs(kept.x - kept.y) > limit * max(min(kept.x, kept.y), 0.01 * kept.z);
    uint cells = reg.sums.w & 0xffffu;
    bool alarmed = (reg.sums.w >> 16u) >= (ALARMS + (cells + CALM - 1u) / CALM);
    if (drifted || alarmed) {
        reg.changed = g_now;
        kept = float3(0.0, 0.0, 0.0);
    }
    reg.kept = kept;
    reg.sums = uint4(0u, 0u, 0u, 0u);
    storeRegion(n, reg);
}

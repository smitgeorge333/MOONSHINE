// GI Radiance Cache: settle pass (HLSL SM 6.6).
#include "common.hlsli"

#define SURE 13.0
#define UNSURE 5.0

void vote(bool compared, bool apart) {
    uint all = WaveActiveCountBits(compared);
    uint far = WaveActiveCountBits(apart);
    if (all != 0u && WaveIsFirstLane()) {
        uint dummy;
        cCounters.InterlockedAdd(CNT_COMPARED, all, dummy);
        cCounters.InterlockedAdd(CNT_APART, far, dummy);
    }
}

float surprise(inout Past past, uint sides, uint count) {
    float2 rates = float2(past.rates & 0xffffu, past.rates >> 16u) / 256.0;
    uint2 runs = uint2(past.runs & 0xffffu, past.runs >> 16u);
    uint2 hits = uint2(sides & 0xffffu, sides >> 16u);
    bool2 unbroken = hits >= uint2(count, count);
    rates += float2(unbroken.x ? 0.0 : float(runs.x + hits.x), unbroken.y ? 0.0 : float(runs.y + hits.y));
    runs = uint2(unbroken.x ? min(runs.x + count, 4095u) : 0u, unbroken.y ? min(runs.y + count, 4095u) : 0u);
    past.seen += float(count);
    float win = min(1.0, float(MOST) / max(past.seen, 1e-6));
    rates *= win;
    past.seen *= win;
    uint2 fixedRates = uint2(rates * 256.0 + 0.5);
    past.rates = fixedRates.x | (fixedRates.y << 16u);
    past.runs = runs.x | (runs.y << 16u);
    float2 usual = (rates + 1.0) / (max(past.seen - float2(runs), rates) + 2.0);
    float2 bits = float2(runs) * -log2(max(usual, 1e-6));
    return max(bits.x, bits.y);
}

[numthreads(64, 1, 1)]
void main(uint3 dtid : SV_DispatchThreadID) {
    uint n = dtid.x;
    uint touchedCount = min(cCounters.Load(CNT_TOUCHED), g_touchedLength);
    if (n >= touchedCount) return;
    uint slot = cTouched.Load(n * 4u);
    uint4 sum = cSums.Load4(slot * 16u);
    cSums.Store4(slot * 16u, uint4(0u, 0u, 0u, 0u));
    uint count = min(sum.w & COUNT, FULL);
    if (count == 0u) return;

    Cell cell = loadCell(slot);
    Past past = loadPast(slot);
    uint sides = cSides.Load(slot * 4u);
    cSides.Store(slot * 4u, 0u);

    float3 light = float3(sum.xyz) / (UNIT * float(count)) * loadExposure(0u);
    uint region = cSlots.Load(slot * 8u + 4u) >> 16u;
    uint age = (g_now - (cell.state >> 16u)) & 0xffffu;
    uint regChanged = cRegions.Load(region * 32u + 28u);
    uint allChanged = cRegions.Load((g_regionMask + 1u) * 32u + 28u);
    uint changed = max(regChanged, allChanged);

    if ((sum.w & NEW_BIT) != 0u || age > FORGOTTEN || (g_now - changed) <= age) {
        cell.light = light;
        cell.state = 0u;
        past.spread = 1.0;
        past.rates = 0u;
        past.runs = 0u;
        past.seen = 0.0;
    }

    uint samples = cell.state & SAMPLES;
    uint doubted = 0u;
    float before = luma(cell.light);
    float after = luma(light);
    float scale = loadExposure(1u);
    float dark = darkness();
    bool compared = samples >= TRUSTED;
    float ratio = (max(after, before) + dark) / (min(after, before) + dark);
    bool apart = compared && ratio > 4.0;
    vote(compared, apart);

    uint4 regionDelta = uint4(0u, 0u, 0u, 0u);
    if (compared) {
        float weight = min(float(count), 16.0) * 16.0;
        regionDelta = uint4(
            uint(min(after * scale, 1024.0) * weight),
            uint(min(before * scale, 1024.0) * weight),
            min(count, 16u),
            1u
        );
        float margin = (4.0 * past.spread / sqrt(float(count)) + 0.2) * before + dark;
        bool jumped = abs(after - before) > margin;
        float bits = surprise(past, sides, count);
        if (jumped) {
            samples = ratio > 16.0 ? 0u : 1u;
        } else if (bits >= SURE) {
            samples = 0u;
            regionDelta.w += 0x10000u;
        } else if (bits >= UNSURE) {
            doubted = DOUBTED;
        }
    }

    if (compared) {
        [allow_uav_condition]
        for (;;) {
            uint first = WaveReadLaneFirst(region);
            if (first == region) {
                uint4 sumRegion = WaveActiveSum(regionDelta);
                if (WaveIsFirstLane()) {
                    uint off = region * 32u;
                    uint dummy;
                    if (sumRegion.x != 0u) cRegions.InterlockedAdd(off + 0u, sumRegion.x, dummy);
                    if (sumRegion.y != 0u) cRegions.InterlockedAdd(off + 4u, sumRegion.y, dummy);
                    cRegions.InterlockedAdd(off + 8u, sumRegion.z, dummy);
                    cRegions.InterlockedAdd(off + 12u, sumRegion.w, dummy);
                }
                break;
            }
        }
    }

    if (samples <= 1u) {
        past.rates = 0u;
        past.runs = 0u;
        past.seen = 0.0;
    }

    float away = abs(after - before) / max(before, dark);
    past.spread = samples == 0u ? 1.0 : lerp(past.spread, min(away * sqrt(float(count)), 3.9), 1.0 / float(min(samples, 16u)));
    float weight = float(count) / float(samples + count);
    samples = min(samples + count, MOST);
    cell.light = lerp(cell.light, light, weight);
    if ((sum.w & BRIGHT) != 0u) samples = 0u;
    cell.state = (g_now << 16u) | doubted | samples;

    storeCell(slot, cell);
    storePast(slot, past);
}

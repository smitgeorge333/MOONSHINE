// GI Radiance Cache: learn pass (HLSL SM 6.6).
#include "common.hlsli"

uint claimSlot(uint first, uint key, uint mark) {
    uint spare = ~0u;
    uint oldest = 3u;
    [unroll]
    for (uint way = 0u; way < WAYS; ++way) {
        uint2 held = cSlots.Load2((first + way) * 8u);
        if (held.x == key) return first + way;
        uint idle = held.x == 0u ? 0x10000u : ((g_now - held.y) & 0xffffu);
        if (idle > oldest) {
            oldest = idle;
            spare = first + way;
        }
    }
    if (spare == ~0u) return spare;
    uint prevFlags;
    cSums.InterlockedOr(spare * 16u + 12u, NEW_BIT, prevFlags);
    if ((prevFlags & NEW_BIT) != 0u) {
        for (uint tries = 0u; tries < 16u; ++tries) {
            uint curKey;
            cSlots.InterlockedOr(spare * 8u, 0u, curKey);
            if (curKey == key) return spare;
        }
        return ~0u;
    }
    uint dummy;
    cSlots.InterlockedExchange(spare * 8u, key, dummy);
    DeviceMemoryBarrier();
    cSlots.InterlockedExchange(spare * 8u + 4u, mark, dummy);
    return spare;
}

uint learnSpot(uint2 sp, uint region, float3 light, bool live) {
    uint slot = ~0u;
    uint mark = (region << 16u) | (g_now & 0xffffu);
    bool bright = false;
    uint3 bits = uint3(0u, 0u, 0u);
    uint sideDelta = 0u;

    if (live) {
        slot = claimSlot(sp.x, sp.y, mark);
        if (slot != ~0u) {
            uint sumW = cSums.Load(slot * 16u + 12u);
            if ((sumW & COUNT) >= FULL) {
                slot = ~0u;
            } else if (max(light.r, max(light.g, light.b)) > BRIGHTEST) {
                bright = true;
            } else {
                if ((sumW & NEW_BIT) == 0u) {
                    Cell cell = loadCell(slot);
                    if ((cell.state & SAMPLES) >= TRUSTED) {
                        float dark = darkness();
                        float ratio = (luma(light) * loadExposure(0u) + dark) / (luma(cell.light) + dark);
                        if (ratio < 0.5) sideDelta = 1u;
                        else if (ratio > 2.0) sideDelta = 0x10000u;
                    }
                }
                bits = uint3(light * UNIT + 0.5);
            }
        }
    }

    uint settled = ~0u;
    if (slot != ~0u) {
        [allow_uav_condition]
        for (;;) {
            uint first = WaveReadLaneFirst(slot);
            if (first == slot) {
                uint many = WaveActiveCountBits(true);
                bool anyBright = WaveActiveAnyTrue(bright);
                uint3 sumBits = WaveActiveSum(bits);
                uint sumSides = WaveActiveSum(sideDelta);
                if (WaveIsFirstLane()) {
                    cSlots.Store(slot * 8u + 4u, mark);
                    uint prevW;
                    cSums.InterlockedAdd(slot * 16u + 12u, many, prevW);
                    uint had = prevW & COUNT;
                    uint dummy;
                    if (had + many <= FULL) {
                        if (anyBright) cSums.InterlockedOr(slot * 16u + 12u, BRIGHT, dummy);
                        if (sumSides != 0u) cSides.InterlockedAdd(slot * 4u, sumSides, dummy);
                        if (sumBits.r != 0u) cSums.InterlockedAdd(slot * 16u + 0u, sumBits.r, dummy);
                        if (sumBits.g != 0u) cSums.InterlockedAdd(slot * 16u + 4u, sumBits.g, dummy);
                        if (sumBits.b != 0u) cSums.InterlockedAdd(slot * 16u + 8u, sumBits.b, dummy);
                        if (had == 0u) settled = slot;
                    } else {
                        cSums.InterlockedAdd(slot * 16u + 12u, uint(-int(many)), dummy);
                    }
                }
                break;
            }
        }
    }
    return settled;
}

void enqueueSettle(uint slot) {
    uint at = appendItem(slot != ~0u, true);
    if (slot != ~0u && at < g_touchedLength) {
        cTouched.Store(at * 4u, slot);
    }
}

[numthreads(64, 1, 1)]
void main(uint3 dtid : SV_DispatchThreadID) {
    uint n = dtid.x;
    bool valid = false;
    Learnt found = (Learnt)0;
    float3 light = float3(0.0, 0.0, 0.0);
    uint learntCount = min(cCounters.Load(CNT_LEARNT), g_queueLength);
    if (n < learntCount) {
        found = loadLearnt(n);
        uint packed = bRadiance.Load(g_radianceOff + found.ray * 4u);
        bool shaded = (packed != UNLIT) && (loadU16(bDistances, g_distancesOff, found.ray) != 0u);
        if (shaded) {
            light = unpackLight(packed);
            valid = true;
        }
    }
    uint sFine = learnSpot(valid ? found.fine : uint2(0u, 0u), valid ? found.region : 0u, light, valid);
    bool doCoarse = valid && found.coarse.y != 0u;
    uint sCoarse = learnSpot(doCoarse ? found.coarse : uint2(0u, 0u), doCoarse ? found.region : 0u, light, doCoarse);
    enqueueSettle(sFine);
    enqueueSettle(sCoarse);
}

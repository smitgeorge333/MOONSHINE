// GI Radiance Cache: lookup pass (HLSL SM 6.6).
#include "common.hlsli"

static uint g_unbroken;

void beginRecall() {
    Region whole = loadRegion(g_regionMask + 1u);
    g_unbroken = cut(whole) ? 0u : (g_now - whole.changed);
}

float3 unproject(uint2 pixel) {
    float2 inv = float2(asfloat(bView.Load(g_viewOff + 19u * 4u)), asfloat(bView.Load(g_viewOff + 20u * 4u)));
    float2 p = (float2(pixel) + 0.5) * inv * 2.0 - 1.0;
    float3 across = float3(
        asfloat(bView.Load(g_viewOff + 4u * 4u)),
        asfloat(bView.Load(g_viewOff + 7u * 4u)),
        asfloat(bView.Load(g_viewOff + 10u * 4u))
    );
    float3 down = float3(
        asfloat(bView.Load(g_viewOff + 5u * 4u)),
        asfloat(bView.Load(g_viewOff + 8u * 4u)),
        asfloat(bView.Load(g_viewOff + 11u * 4u))
    );
    float3 ahead = float3(
        asfloat(bView.Load(g_viewOff + 6u * 4u)),
        asfloat(bView.Load(g_viewOff + 9u * 4u)),
        asfloat(bView.Load(g_viewOff + 12u * 4u))
    );
    return across * p.x - down * p.y + ahead;
}

bool landed(uint at, out uint3 hit) {
    hit = bHits.Load3(g_hitsOff + at * 12u);
    return int(hit.z) < 0 && (hit.y & 1023u) != 1023u && (hit.x & 0x7c00u) != 0x7c00u;
}

float distanceTo(uint3 hit) {
    return f16tof32(hit.x & 0x7fffu);
}

uint solidObject(uint objectIdx) {
    uint at = g_objectsOff + objectIdx * 64u;
    float3 pos = float3(
        asfloat(bObjects.Load(at + 3u * 4u)),
        asfloat(bObjects.Load(at + 7u * 4u)),
        asfloat(bObjects.Load(at + 11u * 4u))
    );
    float3 dir = float3(
        asfloat(bObjects.Load(at + 0u * 4u)),
        asfloat(bObjects.Load(at + 4u * 4u)),
        asfloat(bObjects.Load(at + 8u * 4u))
    );
    int3 place = int3(floor((pos - worldOrigin()) * 4.0));
    int3 facing = int3(round(dir * 8.0));
    return scramble(uint4(asuint(place), asuint(facing.x * 961 + facing.y * 31 + facing.z))).x;
}

uint2 makeSpot(int3 cell, uint surface) {
    uint4 mixed = scramble(uint4(asuint(cell), surface));
    return uint2(mixed.x & g_slotMask & ~(WAYS - 1u), max(mixed.y, 1u));
}

uint lookupKnown(uint2 sp, uint region, out uint state) {
    state = 0u;
    uint foundSlot = ~0u;
    [unroll]
    for (uint way = 0u; way < WAYS; ++way) {
        uint slot = sp.x + way;
        if (cSlots.Load(slot * 8u) != sp.y) continue;
        foundSlot = slot;
        break;
    }
    if (foundSlot == ~0u) return ~0u;
    uint mark = (region << 16u) | (g_now & 0xffffu);
    [allow_uav_condition]
    for (;;) {
        uint first = WaveReadLaneFirst(foundSlot);
        if (first == foundSlot) {
            if (WaveIsFirstLane()) cSlots.Store(foundSlot * 8u + 4u, mark);
            break;
        }
    }
    state = cCells.Load(foundSlot * 16u + 12u);
    uint age = (g_now - (state >> 16u)) & 0xffffu;
    uint regionChanged = cRegions.Load(region * 32u + 28u);
    uint quiet = min(g_now - regionChanged, g_unbroken);
    bool trusted = (state & SAMPLES) >= TRUSTED && (state & DOUBTED) == 0u;
    return (trusted && age <= EXPIRES && age < quiet) ? foundSlot : ~0u;
}

uint recallHit(uint3 hit, float3 place, float3 d, float reach, inout Learnt found, out uint turns) {
    uint ireach = uint(max(reach, 0.0));
    int level = ireach == 0u ? 0 : clamp(int(firstbithigh(ireach)), 0, 10);
    float size = exp2(float(level));
    int3 coarse = int3(floor(place / size));
    int3 fine = int3(floor(place * 4.0 / size));
    uint objectIdx = (hit.z & FAR_BIT) != 0u ? ~0u : (hit.y >> 17u);
    uint identity = (objectIdx >= g_objectCount) ? 0u : solidObject(objectIdx);
    uint octant = uint(d.x < 0.0) | (uint(d.y < 0.0) << 1u) | (uint(d.z < 0.0) << 2u);
    uint surface = uint(level) | (octant << 4u) | ((hit.x >> 27u) << 7u);
    uint region = scramble(uint4(asuint(coarse >> 1), uint(level))).x & g_regionMask;
    found.region = region;
    found.fine = makeSpot(fine, surface + identity);
    found.coarse = makeSpot(coarse, (surface | 0x1000u) + identity);
    uint state;
    uint slot = lookupKnown(found.fine, region, state);
    if (slot != ~0u) {
        float spread = asfloat(cPasts.Load(slot * 16u));
        bool steady = (state & SAMPLES) >= 24u && spread < 0.35;
        turns = steady ? 15u : 7u;
        return slot;
    }
    if ((state & DOUBTED) != 0u || found.coarse.y == 0u) {
        turns = 7u;
        return ~0u;
    }
    slot = lookupKnown(found.coarse, region, state);
    float spread = slot != ~0u ? asfloat(cPasts.Load(slot * 16u)) : 1.0;
    bool steady = slot != ~0u && (state & SAMPLES) >= 24u && spread < 0.35;
    turns = steady ? 7u : 3u;
    return slot;
}

bool skipsRay(uint ray, uint material, uint many, uint turns) {
    uint who = many < MANY ? material : ray;
    return (((scramble(uint4(who, 0u, 0u, 0u)).x >> 16u) + g_now) & turns) != 0u;
}

void uncountMaterial(uint material) {
    [allow_uav_condition]
    for (;;) {
        uint first = WaveReadLaneFirst(material);
        if (first == material) {
            uint fewer = uint(-int(WaveActiveCountBits(true)));
            if (WaveIsFirstLane()) {
                uint prev;
                bBins.InterlockedAdd(g_binsOff + material * 4u, fewer, prev);
            }
            return;
        }
    }
}

float3 rayDirection(uint request) {
    float2 uv = float2(request & 8191u, (request >> 13u) & 8191u) * (2.0 / 8191.0) - 1.0;
    float z = 1.0 - abs(uv.x) - abs(uv.y);
    float r = 1.0 - abs(z);
    float turn = r == 0.0 ? 0.0 : ((abs(uv.y) - abs(uv.x)) / r + 1.0) * 0.78539816;
    float2 xy = float2(cos(turn), sin(turn)) * r * sqrt(max(2.0 - r * r, 0.0));
    float3 d = float3(xy, 1.0 - r * r);
    return float3(uv.x < 0.0 ? -d.x : d.x, uv.y < 0.0 ? -d.y : d.y, z < 0.0 ? -d.z : d.z);
}

bool findRay(uint ray, out Learnt found, out uint material, out float reach, out uint light) {
    found = (Learnt)0;
    material = loadU16(bMaterials, g_materialsOff, ray);
    reach = 0.0;
    light = UNLIT;
    if (material >= min(g_binCount, SPECIAL)) return false;
    uint request = bRequests.Load(g_requestsOff + ray * 4u);
    uint3 hit;
    if (request >= TRACED || !landed(ray, hit)) return false;
    reach = distanceTo(hit);
    float3 d = rayDirection(request);
    uint probe = (ray >> 7u) * 3u;
    uint xy = bProbes.Load(g_probesOff + probe * 4u);
    float dist = asfloat(bProbes.Load(g_probesOff + (probe + 1u) * 4u));
    float3 from = unproject(uint2(xy & 8191u, (xy >> 13u) & 8191u)) * dist;
    found.ray = ray;
    uint turns;
    uint slot = recallHit(hit, from + d * reach - worldOrigin(), d, reach, found, turns);
    if (slot != ~0u && skipsRay(ray, material, bBins.Load(g_binsOff + material * 4u), turns)) {
        Cell cell = loadCell(slot);
        light = packLight(cell.light * loadExposure(1u));
    }
    return true;
}

[numthreads(64, 1, 1)]
void main(uint3 groupId : SV_GroupID, uint groupIndex : SV_GroupIndex) {
    uint ray = groupId.x * 128u + groupId.y * 64u + groupIndex;
    beginRecall();
    Learnt found = (Learnt)0;
    uint material = 0u;
    float reach = 0.0;
    uint light = UNLIT;
    bool shown = (g_hasRadiance != 0u) && (ray < g_rays);
    bool valid = shown && findRay(ray, found, material, reach, light);
    bool kept = valid && light != UNLIT;
    uint at = appendItem(valid && !kept, false);
    if (kept) {
        bRadiance.Store(g_radianceOff + ray * 4u, light);
        storeU16(bDistances, g_distancesOff, ray, f32tof16(reach));
        storeU16(bMaterials, g_materialsOff, ray, NONE_MAT);
        uncountMaterial(material);
    } else if (valid) {
        if (at < g_queueLength) {
            uint dummyState;
            if (found.coarse.y != 0u) lookupKnown(found.coarse, found.region, dummyState);
            storeLearnt(at, found);
        }
    }
}

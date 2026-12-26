// Ported from PengVIn light_cache/common.glsl & recall.glsl to D3D12 HLSL SM 6.6.
// All byte-buffer offsets are explicit so D3D12 ByteAddressBuffer/RWByteAddressBuffer
// matches the exact packed layouts without Vulkan BDA pointers.

#define WAYS 4u
#define TRUSTED 4u
#define MOST 64u
#define EXPIRES 120u
#define FORGOTTEN (8u * EXPIRES)
#define SAMPLES 0x7fu
#define DOUBTED 0x100u
#define COUNT 0xffffu
#define FULL 1023u
#define NEW_BIT 0x10000u
#define BRIGHT 0x20000u
#define NONE_MAT 0xffffu
#define UNLIT 0xffffffffu
#define UNIT 1024.0
#define BRIGHTEST 4096.0
#define MANY 512u
#define FAR_BIT 0x20000000u
#define SPECIAL 0x8000u
#define TRACED 0x40000000u

cbuffer FrameParams : register(b0) {
    uint g_now;
    uint g_rays;
    uint g_binCount;
    uint g_slotMask;
    uint g_regionMask;
    uint g_queueLength;
    uint g_touchedLength;
    uint g_objectCount;
    uint g_hasRadiance;
    uint g_probesOff;
    uint g_requestsOff;
    uint g_radianceOff;
    uint g_distancesOff;
    uint g_materialsOff;
    uint g_hitsOff;
    uint g_binsOff;
    uint g_viewOff;
    uint g_worldOff;
    uint g_exposureOff;
    uint g_sunOff;
    uint g_objectsOff;
    uint g_pad0;
};

// Title read-only buffers (SRV t0..t7)
ByteAddressBuffer bProbes   : register(t0);
ByteAddressBuffer bRequests : register(t1);
ByteAddressBuffer bHits     : register(t2);
ByteAddressBuffer bView     : register(t3);
ByteAddressBuffer bWorld    : register(t4);
ByteAddressBuffer bExposure : register(t5);
ByteAddressBuffer bSun      : register(t6);
ByteAddressBuffer bObjects  : register(t7);

// Title read-write buffers (UAV u0..u3)
RWByteAddressBuffer bRadiance  : register(u0);
RWByteAddressBuffer bDistances : register(u1);
RWByteAddressBuffer bMaterials : register(u2);
RWByteAddressBuffer bBins      : register(u3);

// Persistent cache buffers (UAV u4..u12)
// u4: slots (uint2 per slot, 8B)
// u5: cells (float3 light + uint state, 16B)
// u6: pasts (float spread, uint rates, uint runs, float seen, 16B)
// u7: sides (uint, 4B)
// u8: sums (uint4, 16B)
// u9: regions (uint4 sums, float3 kept, uint changed, 32B)
// u10: queue (Learnt: uint ray, uint region, uint2 fine, uint2 coarse, 24B -> 32B stride)
// u11: touched (uint, 4B)
// u12: counters (learnGroups[3], learnt, settleGroups[3], touched, compared, apart -> 40B)
RWByteAddressBuffer cSlots    : register(u4);
RWByteAddressBuffer cCells    : register(u5);
RWByteAddressBuffer cPasts    : register(u6);
RWByteAddressBuffer cSides    : register(u7);
RWByteAddressBuffer cSums     : register(u8);
RWByteAddressBuffer cRegions  : register(u9);
RWByteAddressBuffer cQueue    : register(u10);
RWByteAddressBuffer cTouched  : register(u11);
RWByteAddressBuffer cCounters : register(u12);

struct Cell {
    float3 light;
    uint state;
};

struct Past {
    float spread;
    uint rates;
    uint runs;
    float seen;
};

struct Region {
    uint4 sums;
    float3 kept;
    uint changed;
};

struct Learnt {
    uint ray;
    uint region;
    uint2 fine;
    uint2 coarse;
};

// Counters byte offsets in cCounters
#define CNT_LEARN_X   0u
#define CNT_LEARNT    12u
#define CNT_SETTLE_X  16u
#define CNT_TOUCHED   28u
#define CNT_COMPARED  32u
#define CNT_APART     36u

float loadExposure(uint idx) {
    return asfloat(bExposure.Load(g_exposureOff + idx * 4u));
}

float3 sunlight() {
    return asfloat(bSun.Load3(g_sunOff));
}

float3 worldOrigin() {
    return asfloat(bWorld.Load3(g_worldOff));
}

Region loadRegion(uint idx) {
    uint off = idx * 32u;
    uint4 a = cRegions.Load4(off);
    uint4 b = cRegions.Load4(off + 16u);
    Region r;
    r.sums = a;
    r.kept = asfloat(b.xyz);
    r.changed = b.w;
    return r;
}

void storeRegion(uint idx, Region r) {
    uint off = idx * 32u;
    cRegions.Store4(off, r.sums);
    cRegions.Store4(off + 16u, uint4(asuint(r.kept), r.changed));
}

Cell loadCell(uint idx) {
    uint4 raw = cCells.Load4(idx * 16u);
    Cell c;
    c.light = asfloat(raw.xyz);
    c.state = raw.w;
    return c;
}

void storeCell(uint idx, Cell c) {
    cCells.Store4(idx * 16u, uint4(asuint(c.light), c.state));
}

Past loadPast(uint idx) {
    uint4 raw = cPasts.Load4(idx * 16u);
    Past p;
    p.spread = asfloat(raw.x);
    p.rates = raw.y;
    p.runs = raw.z;
    p.seen = asfloat(raw.w);
    return p;
}

void storePast(uint idx, Past p) {
    cPasts.Store4(idx * 16u, uint4(asuint(p.spread), p.rates, p.runs, asuint(p.seen)));
}

Learnt loadLearnt(uint idx) {
    uint off = idx * 32u;
    uint4 a = cQueue.Load4(off);
    uint2 b = cQueue.Load2(off + 16u);
    Learnt l;
    l.ray = a.x;
    l.region = a.y;
    l.fine = a.zw;
    l.coarse = b;
    return l;
}

void storeLearnt(uint idx, Learnt l) {
    uint off = idx * 32u;
    cQueue.Store4(off, uint4(l.ray, l.region, l.fine));
    cQueue.Store2(off + 16u, l.coarse);
}

uint loadU16(RWByteAddressBuffer buf, uint baseOff, uint idx) {
    uint byteOff = baseOff + idx * 2u;
    uint word = buf.Load(byteOff & ~3u);
    return (byteOff & 2u) != 0u ? (word >> 16u) : (word & 0xffffu);
}

void storeU16(RWByteAddressBuffer buf, uint baseOff, uint idx, uint val) {
    uint byteOff = baseOff + idx * 2u;
    uint aligned = byteOff & ~3u;
    uint shift = (byteOff & 2u) * 8u;
    uint mask = ~(0xffffu << shift);
    uint shifted = (val & 0xffffu) << shift;
    uint orig;
    buf.InterlockedAnd(aligned, mask, orig);
    buf.InterlockedOr(aligned, shifted, orig);
}

bool cut(Region whole) {
    float before = whole.kept.x;
    float after = loadExposure(1u);
    float3 last = asfloat(whole.sums.xyz);
    float3 moved = sunlight() - last;
    return (before > 0.0 && max(before, after) > 2.0 * min(before, after))
        || (whole.sums.w != 0u && dot(moved, moved) > 2e-5);
}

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

float luma(float3 light) {
    return dot(light, float3(0.2126, 0.7152, 0.0722));
}

float darkness() {
    return 0.002 / max(loadExposure(1u), 1e-6);
}

uint4 scramble(uint4 v) {
    v = v * 1664525u + 1013904223u;
    v += v.yzxy * v.wxyz;
    v ^= v >> 16u;
    v += v.yzxy * v.wxyz;
    return v;
}

uint appendItem(bool wanted, bool settling) {
    uint many = WaveActiveCountBits(wanted);
    uint first = 0u;
    if (many == 0u) return 0u;
    if (WaveIsFirstLane()) {
        if (settling) {
            cCounters.InterlockedAdd(CNT_TOUCHED, many, first);
            uint end = min(first + many, g_touchedLength);
            if (first < g_touchedLength && (first == 0u || ((end - 1u) >> 6u) > ((first - 1u) >> 6u))) {
                uint prev;
                cCounters.InterlockedMax(CNT_SETTLE_X, (end + 63u) >> 6u, prev);
            }
        } else {
            cCounters.InterlockedAdd(CNT_LEARNT, many, first);
            uint end = min(first + many, g_queueLength);
            if (first < g_queueLength && (first == 0u || ((end - 1u) >> 6u) > ((first - 1u) >> 6u))) {
                uint prev;
                cCounters.InterlockedMax(CNT_LEARN_X, (end + 63u) >> 6u, prev);
            }
        }
    }
    return WaveReadLaneFirst(first) + WavePrefixCountBits(wanted);
}
